use std::cell::RefCell;
use std::rc::Rc;

use donnatella_dom::DOCUMENT_NODE;
use donnatella_js::{JsEngine, Loader, ScriptResource};

#[test]
fn fetched_javascript_modules_require_a_javascript_mime_type() {
    let mut doc = donnatella_html::parse(r#"
        <script>globalThis.events = [];</script>
        <script src=/classic.js></script>
        <script type=module src=/plain.js onerror="events.push('plain-error')"></script>
        <script type=module src=/missing.js onerror="events.push('missing-error')"></script>
        <script type=module src=/entry.js onerror="events.push('dependency-error')"></script>
        <script type=module src=/javascript.js></script>
    "#);
    doc.set_url(Some("https://example.test/index.html".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_script_resource_loader(Rc::new(|url| {
        let (body, content_type) = match url.strip_prefix("https://example.test")? {
            "/classic.js" => ("events.push('classic');", Some("text/plain")),
            "/entry.js" => ("import './plain.js'; events.push('entry');", Some("text/javascript")),
            "/plain.js" => ("events.push('plain-module');", Some("text/plain")),
            "/missing.js" => ("events.push('missing-mime');", None),
            "/javascript.js" => ("events.push('module');", Some("Text/JavaScript; charset=utf-8")),
            _ => return None,
        };
        Some(ScriptResource {
            body: body.as_bytes().to_vec(),
            content_type: content_type.map(str::to_owned),
            final_url: Some(url.to_owned()),
            crossed_origin: false,
            nosniff: false,
        })
    }));
    engine.run_document_scripts().unwrap();
    assert!(engine.eval(r#"
        events.join(',') === 'classic,plain-error,missing-error,dependency-error,module'
    "#).unwrap().to_boolean(), "{:?}", engine.host.take_console());
}

#[test]
fn classic_script_bom_overrides_the_response_and_element_encodings() {
    let mut doc = donnatella_html::parse(
        "<!doctype html><script src=bom.js charset=windows-1252></script>",
    );
    doc.character_encoding = "windows-1251";
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_script_resource_loader(Rc::new(|url| {
        assert_eq!(url, "bom.js");
        let mut body = vec![0xff, 0xfe];
        body.extend("globalThis.result = '雪';".encode_utf16().flat_map(u16::to_le_bytes));
        Some(ScriptResource {
            body,
            content_type: Some("text/javascript; charset=utf-8".into()),
            final_url: None,
            crossed_origin: false,
            nosniff: false,
        })
    }));
    engine.run_document_scripts().unwrap();
    assert!(engine.eval("result === '\\u96ea'").unwrap().to_boolean());
}

#[test]
fn redirected_modules_use_response_bases_and_share_records_by_request_url() {
    let mut doc = donnatella_html::parse(r#"
        <script type=module src=/requested/alias.js></script>
        <script type=module src=/requested/alias.js></script>
        <script type=module>
          import * as first from '/requested/alias.js';
          import * as second from '/requested/other-alias.js';
          globalThis.result = first !== second && entryRuns === 2 && childRuns === 1 &&
            first.url === 'https://example.test/entry/main.js' &&
            second.url === first.url &&
            first.childUrl === 'https://example.test/dependency/child.js' &&
            first.leafUrl === 'https://example.test/dependency/leaf.js';
        </script>
    "#);
    doc.set_url(Some("https://example.test/index.html".into()));
    let requests = Rc::new(RefCell::new(Vec::new()));
    let seen = requests.clone();
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_script_resource_loader(Rc::new(move |url| {
        let path = url.strip_prefix("https://example.test")?;
        seen.borrow_mut().push(path.to_owned());
        let (body, final_path) = match path {
            "/requested/alias.js" | "/requested/other-alias.js" => (r#"
                export { childUrl, leafUrl } from './child-alias.js';
                export const url = import.meta.url;
                globalThis.entryRuns = (globalThis.entryRuns ?? 0) + 1;
            "#, "/entry/main.js"),
            "/entry/child-alias.js" => (r#"
                export { leafUrl } from './leaf.js';
                export const childUrl = import.meta.url;
                globalThis.childRuns = (globalThis.childRuns ?? 0) + 1;
            "#, "/dependency/child.js"),
            "/dependency/leaf.js" => ("export const leafUrl = import.meta.url;", path),
            _ => return None,
        };
        Some(ScriptResource {
            body: body.as_bytes().to_vec(),
            content_type: Some("text/javascript".into()),
            final_url: Some(format!("https://example.test{final_path}")),
            crossed_origin: false,
            nosniff: false,
        })
    }));
    engine.run_document_scripts().unwrap();
    assert!(engine.eval("globalThis.result").unwrap().to_boolean(), "{:?}", engine.host.take_console());
    assert_eq!(requests.borrow().as_slice(), [
        "/requested/alias.js", "/entry/child-alias.js", "/dependency/leaf.js", "/requested/other-alias.js",
    ]);
}

#[test]
fn classic_dynamic_import_sanitizes_opaque_response_bases() {
    let mut doc = donnatella_html::parse(r#"
        <script src=/requested/same.js></script>
        <script src=/requested/round-trip.js></script>
        <script src=https://other.test/requested/foreign.js></script>
    "#);
    doc.set_url(Some("https://example.test/index.html".into()));
    let requests = Rc::new(RefCell::new(Vec::new()));
    let seen = requests.clone();
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_script_resource_loader(Rc::new(move |url| {
        seen.borrow_mut().push(url.to_owned());
        let (body, final_url, crossed_origin) = match url {
            "https://example.test/requested/same.js" => (r#"
                globalThis.scriptSrc = document.currentScript.src;
                import('./child.js').then(module => { globalThis.importUrl = module.url; });
            "#, "https://example.test/final/same.js", false),
            "https://example.test/final/child.js" => (
                "export const url = import.meta.url;", url, false,
            ),
            "https://example.test/requested/round-trip.js" => (
                "import('./round-trip-child.js').catch(error => { globalThis.roundTripBlocked = error instanceof TypeError; });",
                "https://example.test/final/round-trip.js", true,
            ),
            "https://other.test/requested/foreign.js" => (
                r#"
                    import('./foreign-child.js').catch(error => { globalThis.foreignBlocked = error instanceof TypeError; });
                    import('https://example.test/final/child.js').then(module => { globalThis.absoluteImport = module.url; });
                "#,
                "https://other.test/final/foreign.js", false,
            ),
            _ => return None,
        };
        Some(ScriptResource {
            body: body.as_bytes().to_vec(),
            content_type: Some("text/javascript".into()),
            final_url: Some(final_url.to_owned()),
            crossed_origin,
            nosniff: false,
        })
    }));
    engine.run_document_scripts().unwrap();
    engine.pump_jobs().unwrap();
    assert!(engine.eval(r#"
        globalThis.scriptSrc === 'https://example.test/requested/same.js' &&
        globalThis.importUrl === 'https://example.test/final/child.js' &&
        globalThis.roundTripBlocked && globalThis.foreignBlocked &&
        globalThis.absoluteImport === globalThis.importUrl
    "#).unwrap().to_boolean(), "{:?}", engine.host.take_console());
    assert_eq!(requests.borrow().as_slice(), [
        "https://example.test/requested/same.js",
        "https://example.test/final/child.js",
        "https://example.test/requested/round-trip.js",
        "https://other.test/requested/foreign.js",
    ]);
}

#[test]
fn custom_classic_loader_accepts_same_origin_crossorigin_scripts() {
    let mut doc = donnatella_html::parse(r#"
        <script>globalThis.events = [];</script>
        <script crossorigin src=/local.js></script>
        <script crossorigin src=/redirect.js onerror="events.push('redirect-blocked')"></script>
        <script crossorigin src=https://other.test/foreign.js onerror="events.push('foreign-blocked')"></script>
    "#);
    doc.set_url(Some("https://example.test/index.html".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_script_resource_loader(Rc::new(|url| {
        let (body, final_url, crossed_origin) = match url {
            "https://example.test/local.js" => ("events.push('local');", None, false),
            "https://example.test/redirect.js" => (
                "events.push('redirect');", Some("https://example.test/final.js"), true,
            ),
            _ => panic!("unexpected script request: {url}"),
        };
        Some(ScriptResource {
            body: body.as_bytes().to_vec(),
            content_type: None,
            final_url: final_url.map(str::to_owned),
            crossed_origin,
            nosniff: false,
        })
    }));
    engine.run_document_scripts().unwrap();
    assert!(engine.eval("events.join() === 'local,redirect-blocked,foreign-blocked'")
        .unwrap().to_boolean(), "{:?}", engine.host.take_console());
}

#[test]
fn timer_errors_dispatch_the_original_value_to_window_handlers() {
    let mut doc = donnatella_html::parse("<script src=/local.js></script>");
    doc.set_url(Some("https://example.test/app/index.html".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_script_resource_loader(Rc::new(|url| Some(ScriptResource {
        body: b"globalThis.original = new Error('function failed');".to_vec(),
        content_type: Some("text/javascript".into()),
        final_url: Some(url.into()),
        crossed_origin: false,
        nosniff: false,
    })));
    engine.run_document_scripts().unwrap();
    engine.eval(r#"
        const seen = [], legacy = [];
        let continued = false;
        window.addEventListener('error', event => {
            seen.push(event);
            event.preventDefault();
        });
        window.onerror = function (message, filename, line, column, value) {
            legacy.push(this === window && typeof message === 'string' && typeof filename === 'string' &&
                line === 0 && column === 0 && value);
            return true;
        };
        setTimeout(() => { throw original; }, 0);
        setTimeout("throw new Error('string failed')", 0);
        setTimeout(function () { throw original; }.bind(null), 0);
        setTimeout(() => { continued = true; }, 0);
    "#).unwrap();
    engine.pump_timers_until_quiet(5).unwrap();
    assert_eq!(engine.eval(r#"
        continued && seen.length === 3 && legacy.length === 3 &&
        seen.every(e => e instanceof ErrorEvent && e.isTrusted && e.cancelable &&
            e.defaultPrevented && e.target === window) &&
        seen[0].error === original && legacy[0] === original &&
        seen[1].error === legacy[1] && seen[1].error.message === 'string failed' &&
        seen[2].error === null && legacy[2] === null && seen[2].message === 'Script error.'
    "#).unwrap().as_boolean(), Some(true));
    assert!(engine.host.take_console().is_empty());
}

#[test]
fn timer_errors_do_not_expose_values_from_opaque_classic_scripts() {
    let mut doc = donnatella_html::parse(r#"
        <script>
          globalThis.checked = [];
          addEventListener('error', event => {
            checked.push(event instanceof ErrorEvent && event.isTrusted && event.cancelable &&
                event.error === null && event.filename === '' && event.message === 'Script error.');
          });
          window.onerror = (message, filename, line, column, value) => {
            checked.push(message === 'Script error.' && filename === '' &&
                line === 0 && column === 0 && value === null);
          };
        </script>
        <script src="https://other.test/opaque.js"></script>
    "#);
    doc.set_url(Some("https://example.test/app/index.html".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_script_resource_loader(Rc::new(|url| Some(ScriptResource {
        body: b"setTimeout(() => { throw new Error('opaque'); }, 0);".to_vec(),
        content_type: Some("text/javascript".into()),
        final_url: Some(url.into()),
        crossed_origin: false,
        nosniff: false,
    })));
    engine.run_document_scripts().unwrap();
    engine.pump_timers_until_quiet(5).unwrap();
    assert_eq!(engine.eval("checked.length === 2 && checked.every(Boolean)")
        .unwrap().as_boolean(), Some(true));
    assert!(!engine.host.take_console().is_empty());
}

#[test]
fn detached_iframe_timers_are_inert_only_for_the_last_same_origin() {
    let mut doc = donnatella_html::parse("<iframe id=frame></iframe><iframe id=opaque sandbox=allow-scripts></iframe>");
    doc.set_url(Some("https://example.test/page".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.eval(r#"
        const frame = document.getElementById('frame');
        const detached = frame.contentWindow;
        const captured = detached.setTimeout;
        const opaqueFrame = document.getElementById('opaque');
        const opaque = opaqueFrame.contentWindow;
        frame.remove();
        opaqueFrame.remove();

        let ran = false;
        let conversions = 0;
        const callback = () => { ran = true; };
        const delay = { valueOf() { conversions++; return 0; } };
        if (detached.setTimeout(callback, delay) !== 0 ||
            detached.setInterval(callback, delay) !== 0 ||
            captured(callback, delay) !== 0 ||
            detached.setTimeout !== detached.setTimeout ||
            !('setInterval' in detached) ||
            typeof detached.clearTimeout !== 'function' ||
            detached.clearInterval(1) !== undefined || conversions !== 3) {
            throw Error('detached timer behavior');
        }
        for (const access of [() => opaque.setTimeout, () => 'setInterval' in opaque]) {
            let denied = false;
            try { access(); } catch (error) { denied = error.name === 'SecurityError'; }
            if (!denied) throw Error('detached opaque timer access');
        }
    "#).unwrap();
    engine.pump_timers_until_quiet(50).unwrap();
    assert!(!engine.eval("ran").unwrap().to_boolean());
}

#[test]
fn timer_callbacks_keep_their_arguments_and_receive_the_timer_window() {
    let mut doc = donnatella_html::parse("<iframe id=child></iframe>");
    doc.set_url(Some("https://example.test/app/index.html".into()));
    let node = doc.get_element_by_id("child").unwrap();
    let mut engine = JsEngine::new(doc).unwrap();
    engine.eval(r#"
        const child = document.getElementById('child').contentWindow;
        const token = {};
        let timeoutPassed = false;
        const intervalResults = [];
        setTimeout(function (object, value, explicitUndefined) {
            'use strict';
            timeoutPassed = this === window && object === token && value === 42 &&
                explicitUndefined === undefined && arguments.length === 3;
        }, 0, token, 42, undefined);
        const repeating = child.setInterval(function (object, expectedWindow) {
            'use strict';
            intervalResults.push(this === expectedWindow && globalThis === window && object === token);
            if (intervalResults.length === 2) child.clearTimeout(String(repeating));
        }, 1, token, child);
    "#).unwrap();

    engine.pump_timers().unwrap();
    assert_eq!(engine.eval("timeoutPassed && intervalResults.length === 0")
        .unwrap().as_boolean(), Some(true));

    for _ in 0..4 {
        std::thread::sleep(std::time::Duration::from_millis(2));
        engine.with_initial_frame(node, 0, |child| child.pump_timers().unwrap()).unwrap();
    }
    assert_eq!(engine.eval("intervalResults.length === 2 && intervalResults.every(Boolean)")
        .unwrap().as_boolean(), Some(true));
}

#[test]
fn string_timers_execute_classic_scripts_with_the_prepared_base() {
    let mut doc = donnatella_html::parse(r#"
        <!doctype html>
        <base href="/initial/">
        <script src="/requested/entry.js"></script>
    "#);
    doc.set_url(Some("https://example.test/app/index.html".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_script_resource_loader(Rc::new(|url| {
        let (body, final_url) = match url {
            "https://example.test/requested/entry.js" => (r#"
                globalThis.events = [];
                globalThis.intervalRuns = 0;
                window.onerror = () => events.push('error');
                let id = setInterval(
                  'if (++intervalRuns === 2) clearTimeout(String(id))',
                  1
                );
                clearInterval(String(setTimeout("events.push('uncleared')", 0)));
                setTimeout({ toString() {
                  setTimeout("events.push('coercion')", 0);
                  return "events.push('timer')";
                } }, 0);
                setTimeout("var timerGlobal = '雪'; setTimeout(() => events.push('function'), 0)", 0);
                setTimeout("throw new Error('timer error')", 0);
                setTimeout("import('./child.js').then(m => globalThis.importUrl = m.url)", 0);
            "#, "https://example.test/final/entry.js"),
            "https://example.test/final/child.js" | "https://example.test/changed/live.js" => (
                "export const url = import.meta.url;", url,
            ),
            _ => panic!("unexpected script request: {url}"),
        };
        Some(ScriptResource {
            body: body.as_bytes().to_vec(),
            content_type: Some("text/javascript".into()),
            final_url: Some(final_url.to_owned()),
            crossed_origin: false,
            nosniff: false,
        })
    }));
    engine.run_document_scripts().unwrap();
    let timeout = engine.eval("setTimeout").unwrap();
    timeout.as_callable().unwrap().call(
        &boa_engine::JsValue::undefined(),
        &[boa_engine::js_string!("import('./live.js').then(m => globalThis.liveBase = m.url)").into()],
        &mut engine.ctx,
    ).unwrap();
    engine.eval("document.querySelector('base').href = '/changed/'").unwrap();
    assert!(engine.eval("events.length === 0 && intervalRuns === 0")
        .unwrap().to_boolean());
    for _ in 0..4 {
        std::thread::sleep(std::time::Duration::from_millis(2));
        engine.pump_timers().unwrap();
    }
    assert!(engine.eval(r#"
        events.join(',') === 'coercion,timer,error,function' &&
        intervalRuns === 2 && window.timerGlobal === '雪' &&
        importUrl === 'https://example.test/final/child.js' &&
        liveBase === 'https://example.test/changed/live.js'
    "#).unwrap().to_boolean(), "{:?}", engine.host.take_console());
}

#[test]
fn inline_import_maps_resolve_scopes_and_preserve_earlier_resolutions() {
    let (parser, mut doc) = donnatella_html::ScriptedParser::new(r#"
        <!doctype html><base href=/mapped/>
        <script>import('./early.js').then(module => { globalThis.early = module.value; });</script>
        <script type="importmap">
          {
            "imports": {
              "pkg/": "./general/", "pkg/special/": "./precise/",
              "feature": "./global.js", "./early.js": "./unexpected.js", "blocked": null
            },
            "scopes": {
              "/mapped/app/": {"feature": "./app.js"},
              "/mapped/app/main.js": {"feature": "./exact.js"}
            }
          }
        </script>
        <script type="importmap">{"imports":{"feature":"./unexpected.js"}}</script>
        <script type="importmap" src="unrequested.json" onerror="globalThis.externalRejected = true"></script>
        <script type="module" src="app/main.js"></script>
    "#, donnatella_html::ParserMode::Html5);
    doc.set_url(Some("https://example.test/index.html".into()));
    let requests = Rc::new(RefCell::new(Vec::new()));
    let seen = requests.clone();
    let loader: Loader = Rc::new(move |url| {
        seen.borrow_mut().push(url.to_owned());
        let source = match url.strip_prefix("https://example.test/mapped/")? {
            "early.js" => "export const value = 'early';",
            "exact.js" => "export const value = 'exact';",
            "precise/item.js" => "export const value = 'item';",
            "app/main.js" => r#"
                import { value as feature } from 'feature';
                import { value as item } from 'pkg/special/item.js';
                import { value as again } from '../early.js';
                let blocked = false;
                try { import.meta.resolve('blocked'); } catch (e) { blocked = e instanceof TypeError; }
                globalThis.result = [feature, item, again, blocked,
                    import.meta.resolve('pkg/x.js')];
            "#,
            _ => return None,
        };
        Some(source.as_bytes().to_vec())
    });
    let mut engine = JsEngine::with_loader(doc, Some(loader)).unwrap();
    engine.run_html_parser(parser).unwrap();
    assert!(engine.eval(r#"
        HTMLScriptElement.supports('importmap') && externalRejected && early === 'early' &&
        JSON.stringify(result) == '["exact","item","early",true,"https://example.test/mapped/general/x.js"]'
    "#).unwrap().to_boolean(), "{:?}", engine.host.take_console());
    assert_eq!(requests.borrow().as_slice(), [
        "https://example.test/mapped/early.js",
        "https://example.test/mapped/app/main.js",
        "https://example.test/mapped/exact.js",
        "https://example.test/mapped/precise/item.js",
    ]);
}

#[test]
fn parser_scripts_respect_type_timing_and_current_script() {
    let mut doc = donnatella_html::parse(
        r#"
        <!doctype html>
        <script id=first language=JavaScript1.5>
            window.execution = [document.currentScript.id + ":" + document.readyState];
            document.getElementById("removed").remove();
            document.onreadystatechange = () => execution.push("state:" + document.readyState);
            document.addEventListener("DOMContentLoaded", () => execution.push("ready:" + document.readyState));
            window.addEventListener("load", () => execution.push("load:" + document.readyState));
        </script>
        <script src=late.js defer></script>
        <script id=removed>execution.push("removed");</script>
        <script type=application/json src=ignored.js>execution.push("data");</script>
        <script type=text/javascript;charset=utf-8>execution.push("parameters");</script>
        <script type="application/javascript&#xA0;">execution.push("unicode whitespace");</script>
        <script type="&#x9; Application/X-JavaScript&#xC; ">execution.push("classic");</script>
        <script nomodule src=fallback.js></script>
        <script nomodule>execution.push("inline fallback");</script>
        <script type=module nomodule>window.execution.push("module:" + document.currentScript);</script>
        <script src=async.js async></script>
        <script type="" language=other>execution.push("empty type");</script>
    "#,
    );
    doc.url = Some("http://example.test/page".into());
    let requests = Rc::new(RefCell::new(Vec::<String>::new()));
    let seen = requests.clone();
    let loader: Loader = Rc::new(move |url| {
        seen.borrow_mut().push(url.to_owned());
        match url.rsplit('/').next().unwrap() {
            "late.js" => Some(b"execution.push('defer:' + document.readyState);".to_vec()),
            "async.js" => Some(b"execution.push('async');".to_vec()),
            _ => None,
        }
    });
    let mut engine = JsEngine::with_loader(doc, Some(loader)).unwrap();
    engine.run_document_scripts().unwrap();
    engine.run_document_scripts().unwrap();
    assert_eq!(
        requests.borrow().as_slice(),
        ["http://example.test/late.js"]
    );
    engine
        .dispatch_event(DOCUMENT_NODE, "DOMContentLoaded")
        .unwrap();
    engine.dispatch_event(DOCUMENT_NODE, "load").unwrap();
    assert_eq!(
        requests.borrow().as_slice(),
        [
            "http://example.test/late.js",
            "http://example.test/async.js"
        ]
    );
    let matches = engine.eval(r#"execution.join(",") === "first:loading,classic,empty type,state:interactive,defer:interactive,module:null,ready:interactive,async,state:complete,load:complete""#).unwrap();
    assert!(matches.to_boolean(), "{:?}", engine.host.take_console());
}

#[test]
fn dynamic_inline_scripts_preserve_execution_state_and_inert_markup() {
    let mut engine = JsEngine::new(donnatella_html::parse("<!doctype html><body></body>")).unwrap();
    engine.run_document_scripts().unwrap();
    engine.eval(r#"
        let trace = [];
        let outer = document.createElement("script");
        outer.id = "outer";
        outer.textContent = `
            trace.push(document.currentScript.id);
            let childScript = document.createElement("script");
            childScript.id = "child";
            childScript.textContent = "trace.push(document.currentScript.id)";
            document.body.appendChild(childScript);
            trace.push(document.currentScript.id);
        `;
        document.body.appendChild(outer);
        if (trace.join() !== "outer,child,outer" || document.currentScript !== null)
            throw new Error("nested dynamic script did not execute synchronously or restore currentScript");
        outer.remove();
        document.body.appendChild(outer);
        document.body.appendChild(outer.cloneNode(true));

        let edit = document.createElement("div");
        edit.innerHTML = "<script>trace.push('innerHTML')</script>";
        document.body.appendChild(edit);
        document.body.appendChild(edit.firstChild.cloneNode(true));
        let inert = new DOMParser().parseFromString("<script>trace.push('DOMParser HTML')</script>", "text/html");
        document.body.appendChild(document.importNode(inert.querySelector("script"), true));
        let xml = new DOMParser().parseFromString(
            '<script xmlns="http://www.w3.org/1999/xhtml">trace.push("DOMParser XML")</script>', "application/xhtml+xml"
        );
        document.body.appendChild(document.adoptNode(xml.documentElement));

        let detached = document.implementation.createHTMLDocument("");
        let fresh = detached.createElement("script");
        fresh.textContent = "trace.push('adopted')";
        detached.body.appendChild(fresh);
        document.body.append(fresh, fresh);
        let editable = document.createElement("script");
        let empty = document.createTextNode("");
        editable.appendChild(empty);
        document.body.appendChild(editable);
        empty.data = "trace.push('edited')";
        if (trace.join() !== "outer,child,outer,adopted,edited")
            throw new Error("script executed twice, inert markup ran, or a connected script failed to prepare: " + trace);
    "#).unwrap();
}

#[test]
fn dynamic_external_scripts_dispatch_load_and_error_once() {
    let mut doc = donnatella_html::parse("<!doctype html><base href='/scripts/'><body></body>");
    doc.url = Some("http://example.test/page".into());
    let calls = Rc::new(RefCell::new(Vec::new()));
    let seen = calls.clone();
    let loader: Loader = Rc::new(move |url| {
        seen.borrow_mut().push(url.to_owned());
        (url == "http://example.test/scripts/ok.js")
            .then(|| b"result.push(document.currentScript.id);".to_vec())
    });
    let mut engine = JsEngine::with_loader(doc, Some(loader)).unwrap();
    engine.run_document_scripts().unwrap();
    engine
        .eval(
            r#"
        let result = [];
        let valid = document.createElement("script");
        valid.id = "external";
        valid.addEventListener("load", e => {
            if (e.target === valid && !e.bubbles && e.isTrusted) result.push("load");
        });
        document.body.appendChild(valid);
        valid.setAttribute("src", "ok.js");
        valid.setAttribute("src", "unused.js");
        let invalid = document.createElement("script");
        invalid.setAttribute("src", "missing.js");
        invalid.addEventListener("load", () => result.push("unexpected"));
        invalid.addEventListener("error", e => {
            if (e.target === invalid && !e.bubbles && e.isTrusted) result.push("error");
        });
        document.body.appendChild(invalid);
        Promise.resolve().then(() => result.push("microtask"));
        if (result.length) throw new Error("dynamic external script ran synchronously");
    "#,
        )
        .unwrap();
    engine.pump_timers().unwrap();
    assert_eq!(
        calls.borrow().as_slice(),
        [
            "http://example.test/scripts/ok.js",
            "http://example.test/scripts/missing.js"
        ]
    );
    let result = engine
        .eval("result.join(',') === 'microtask,external,load,error'")
        .unwrap();
    assert!(result.to_boolean(), "{:?}", engine.host.take_console());
}

#[test]
fn script_interface_reflects_live_attributes_in_html4_html5_and_xhtml() {
    let html = "<!doctype html><script id=empty></script>";
    let docs = [
        donnatella_html::parse(html),
        donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><script id="empty"/></head><body/></html>"#,
        ).unwrap(),
    ];
    for mut doc in docs {
        if doc.is_xml {
            doc.content_type = Some("application/xhtml+xml");
        }
        let mut engine = JsEngine::new(doc).unwrap();
        engine.eval(r#"
            const parsed = document.getElementById("empty");
            if (!(parsed instanceof HTMLScriptElement) || parsed.async)
                throw new Error("parser script interface or initial force-async");
            let script = document.createElement("script");
            if (!script.async || !HTMLScriptElement.supports("module") || HTMLScriptElement.supports("MODULE"))
                throw new Error("dynamic async or constructor support");
            script.setAttribute("async", "");
            script.removeAttribute("async");
            if (script.async) throw new Error("async attribute did not clear force-async");
            script.noModule = true;
            script.defer = true;
            script.htmlFor = "window";
            script.event = "onload";
            script.referrerPolicy = "no-referrer";
            if (!script.hasAttribute("nomodule") || !script.hasAttribute("defer") ||
                script.getAttribute("for") !== "window" || script.getAttribute("event") !== "onload" ||
                script.referrerPolicy !== "no-referrer")
                throw new Error("script attribute reflection");
            script.appendChild(document.createComment("comment"));
            script.appendChild(document.createTextNode("text"));
            const child = document.createElement("span");
            child.textContent = "descendant";
            script.appendChild(child);
            if (script.text !== "text" || script.textContent !== "textdescendant")
                throw new Error("script text includes descendant text");
        "#).unwrap();
        engine.run_document_scripts().unwrap();
        assert!(engine.eval("parsed.async").unwrap().to_boolean());
    }
}

#[test]
fn classic_scripts_enforce_nosniff_and_integrity() {
    let mut doc = donnatella_html::parse(r#"
        <script>globalThis.events = [];</script>
        <script src=/bad-mime onerror="events.push('mime')"></script>
        <script src=/bad-hash integrity="sha256-LPJNul+wow4m6DsqxbninhsWHlwfp0JecwQzYpOLmCQ=" onerror="events.push('hash')"></script>
        <script src=/good></script>
    "#);
    doc.set_url(Some("https://example.test/index.html".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_script_resource_loader(Rc::new(|url| Some(ScriptResource {
        body: b"events.push('ran');".to_vec(),
        content_type: Some(if url.ends_with("bad-mime") { "text/plain" } else { "text/javascript" }.into()),
        final_url: Some(url.to_owned()),
        crossed_origin: false,
        nosniff: true,
    })));
    engine.run_document_scripts().unwrap();
    assert!(engine.eval("events.join(',') === 'mime,hash,ran'").unwrap().to_boolean());
}

#[test]
fn module_integrity_uses_cached_response_bytes() {
    let mut doc = donnatella_html::parse(r#"
        <script type=module src=/module.js integrity="sha256-ppt3trt4hI+qb61LgWDbJApyHEKcw0jddj0/EyN4OlY="></script>
        <script type=module src=/module.js integrity="sha256-YQ==" onerror="globalThis.mismatch = true"></script>
    "#);
    doc.set_url(Some("https://example.test/index.html".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    let calls = Rc::new(std::cell::Cell::new(0));
    let counter = calls.clone();
    engine.set_script_resource_loader(Rc::new(move |url| {
        counter.set(counter.get() + 1);
        Some(ScriptResource {
            body: b"globalThis.moduleRuns = (globalThis.moduleRuns || 0) + 1;".to_vec(),
            content_type: Some("text/javascript".into()),
            final_url: Some(url.into()),
            crossed_origin: false,
            nosniff: true,
        })
    }));
    engine.run_document_scripts().unwrap();
    engine.pump_timers_until_quiet(5).unwrap();
    assert_eq!(calls.get(), 1);
    assert!(engine.eval("globalThis.moduleRuns === 1 && globalThis.mismatch === true").unwrap().to_boolean());
}
