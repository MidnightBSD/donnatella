use donnatella_html::parse;
use donnatella_js::JsEngine;

#[test]
fn reset_restores_the_latest_default_and_resumes_clean_tracking() {
    let mut js = JsEngine::new(parse("<form id=f><textarea id=t required>\nseed</textarea></form><textarea id=x form=f>external</textarea>")).unwrap();
    js.eval(r#"
        const form = document.getElementById('f');
        const textarea = document.getElementById('t');
        const external = document.getElementById('x');
        if (!(textarea instanceof HTMLTextAreaElement) || textarea.type !== 'textarea' ||
            textarea.value !== 'seed' || textarea.defaultValue !== 'seed' || textarea.cols !== 20 || textarea.rows !== 2)
            throw Error('initial textarea interface and defaults');
        textarea.cols = 27;
        textarea.setAttribute('rows', ' +13row');
        if (textarea.getAttribute('cols') !== '27' || textarea.rows !== 13) throw Error('reflected dimensions');
        textarea.rows = 0;
        if (textarea.rows !== 2 || textarea.getAttribute('rows') !== '2') throw Error('zero falls back');
        textarea.rows = 13;
        textarea.cols = -1;
        if (textarea.cols !== 20 || textarea.getAttribute('cols') !== '20') throw Error('bounded dimension');

        textarea.value = '';
        textarea.setAttribute('value', 'irrelevant');
        textarea.defaultValue = 'changed';
        external.value = 'edited';
        let count = 0;
        form.onreset = e => { if (count++ === 0) e.preventDefault(); };
        form.reset();
        if (textarea.value !== '' || !textarea.validity.valueMissing || external.value !== 'edited')
            throw Error('canceled reset');
        form.reset();
        if (textarea.value !== 'changed' || textarea.validity.valueMissing || external.value !== 'external')
            throw Error('restored defaults');
        textarea.firstChild.data = 'line\r\n🙂';
        if (textarea.defaultValue !== 'line\r\n🙂' || textarea.value !== 'line\n🙂' || textarea.textLength !== 7)
            throw Error('clean value, DOMString data and UTF-16 length');

        const shallow = textarea.cloneNode();
        if (shallow.defaultValue !== '' || shallow.value !== textarea.value) throw Error('shallow pristine clone');
        shallow.defaultValue = 'replacement';
        if (shallow.value !== 'replacement') throw Error('clone follows child changes while clean');
        textarea.value = 'live';
        const copy = textarea.cloneNode(true);
        copy.defaultValue = 'copy';
        if (copy.value !== 'live' || textarea.defaultValue !== 'line\r\n🙂') throw Error('dirty clone');
    "#).unwrap();
}

#[test]
fn computed_placeholder_style_tracks_the_originating_textarea() {
    let mut js = JsEngine::new(parse(
        "<style>textarea {color: blue; background-color: white}
         textarea::placeholder {color: red; opacity: 0.5; background-color: inherit}
         textarea.changed::placeholder {color: green}</style><textarea placeholder='Hint'></textarea>",
    )).unwrap();
    js.eval(r#"
        const textarea = document.querySelector('textarea');
        const hint = getComputedStyle(textarea, '::placeholder');
        if (hint.color !== 'rgb(255, 0, 0)' || hint.opacity !== '0.5' || hint.backgroundColor !== 'rgb(255, 255, 255)' ||
            getComputedStyle(textarea).color !== 'rgb(0, 0, 255)')
            throw Error('placeholder style must be separate from the textarea style');
        textarea.className = 'changed';
        if (hint.color !== 'rgb(0, 128, 0)') throw Error('placeholder style must remain live');
    "#).unwrap();
}

#[test]
#[ignore = "set DONNATELLA_WPT_TEXTAREA_DIR to the pinned the-textarea-element directory"]
fn pinned_wpt_textarea_value_cloning_and_wrapping() {
    let directory =
        std::path::PathBuf::from(std::env::var_os("DONNATELLA_WPT_TEXTAREA_DIR").unwrap());
    for (file, expected) in [
        ("value-defaultValue-textContent.html", 12),
        ("cloning-steps.html", 2),
        ("textarea-textLength.html", 1),
        ("textarea-type.html", 1),
        ("textarea-maxlength.html", 5),
        ("textarea-minlength.html", 5),
        ("textarea-placeholder-lineheight.html", 2),
        ("wrapping-transformation.window.js", 8),
    ] {
        let contents = std::fs::read_to_string(directory.join(file)).unwrap();
        let script_only = file.ends_with(".js");
        let mut js = JsEngine::new(parse(if script_only { "<!doctype html><body></body>" } else { &contents })).unwrap();
        js.eval(r#"
            var checked = 0, assertionFailures = [];
            function test(fn, name) {
              const cleanups = [];
              try { fn({add_cleanup(fn) { cleanups.push(fn); }}); checked++; }
              catch (error) { assertionFailures.push(name + ': ' + error); }
              finally { for (const cleanup of cleanups.reverse()) cleanup(); }
            }
            function assert_true(actual, message) {
              assert_equals(actual, true, message);
            }
            function assert_equals(actual, expected, message) {
              if (!Object.is(actual, expected)) throw Error((message || '') + ' actual: ' + actual + ' expected: ' + expected);
            }
            function assert_throws_dom(name, fn) {
              let error;
              try { fn(); } catch (caught) { error = caught; }
              const actual = name === 'INDEX_SIZE_ERR' ? 'IndexSizeError' : name;
              if (!error || error.name !== actual) throw Error('expected ' + actual + ', got ' + (error && error.name));
            }
        "#).unwrap();
        if script_only {
            js.eval(&contents).unwrap();
        } else {
            js.run_document_scripts().unwrap();
        }
        let failures = js.eval("assertionFailures.join('\\n')").unwrap();
        assert_eq!(
            failures.as_string().unwrap().to_std_string_lossy(),
            "",
            "{file}"
        );
        assert_eq!(
            js.eval("checked").unwrap().as_number(),
            Some(expected as f64),
            "{file}"
        );
    }
}

#[test]
fn textarea_values_and_reset_work_in_html4_and_xhtml() {
    let html4 = donnatella_html::parse_with_mode(
        "<!DOCTYPE HTML PUBLIC '-//W3C//DTD HTML 4.01 Transitional//EN'>
         <form id=f><textarea id=t>\nseed &amp; data</textarea></form>",
        donnatella_html::ParserMode::Html4,
    );
    let xhtml = donnatella_xml::parse(
        "<html xmlns='http://www.w3.org/1999/xhtml'><body>
           <form id='f'><textarea id='t'><![CDATA[seed & data]]></textarea></form>
         </body></html>",
    ).unwrap();
    for document in [html4, xhtml] {
        let mut js = JsEngine::new(document).unwrap();
        let result = js.eval(r#"
            const field = document.getElementById('t');
            if (!(field instanceof HTMLTextAreaElement) || field.value !== 'seed & data')
                throw Error('initial parsed value');
            field.value = 'new\r\nvalue';
            if (field.value !== 'new\nvalue' || field.defaultValue !== 'seed & data')
                throw Error('live value and markup default');
            document.getElementById('f').reset();
            field.value === 'seed & data'
        "#).unwrap();
        assert!(result.to_boolean());
    }
}
