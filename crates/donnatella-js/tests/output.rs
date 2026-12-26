use donnatella_js::JsEngine;

#[test]
fn output_tracks_its_default_and_reset_obeys_form_ownership_and_cancellation() {
    let mut engine = JsEngine::new(donnatella_html::parse(
        "<form id=f><label>Result <output id=r>source</output></label></form>
         <output id=e form=f>external</output><form id=g><output id=o>other</output></form>",
    ))
    .unwrap();
    let result = engine
        .eval(
            r#"
        const byId = id => document.getElementById(id);
        const f = byId('f'), r = byId('r'), e = byId('e'), o = byId('o');
        r.textContent = 'updated default';
        r.value = '<b>calculated</b>';
        const plainText = r.defaultValue === 'updated default' &&
            r.innerHTML === '&lt;b&gt;calculated&lt;/b&gt;' && r.type === 'output';
        r.defaultValue = 'new default';
        r.textContent = 'live text';
        e.value = 'calculated external';
        o.value = 'leave alone';
        f.onreset = event => { event.preventDefault(); f.reset(); };
        f.reset();
        const canceled = r.value === 'live text' && r.defaultValue === 'new default';
        f.onreset = null;
        f.reset();
        const owners = r.form === f && e.form === f && o.form === byId('g');
        plainText && canceled && owners && r.labels.length === 1 && r.value === 'new default' &&
            r.defaultValue === 'new default' && e.value === 'external' && o.value === 'leave alone';
    "#,
        )
        .unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn output_html_for_is_live_and_validity_never_blocks_submission() {
    let mut engine =
        JsEngine::new(donnatella_html::parse("<output for='x x y'></output>")).unwrap();
    let result = engine
        .eval(
            r#"
        const output = document.querySelector('output');
        const tokens = output.htmlFor;
        const initial = tokens === output.htmlFor && tokens.length === 2 &&
            tokens[0] === 'x' && tokens[1] === 'y' && tokens.value === 'x x y' &&
            Object.prototype.toString.call(tokens) === '[object DOMTokenList]';
        tokens.add('z');
        const recorded = output.getAttribute('for') === 'x y z';
        output.htmlFor = 'a b';
        tokens.replace('a','c');
        tokens.toggle('b', false);
        output.setCustomValidity('error');
        initial && recorded && String(tokens) === 'c' && [...tokens].join(',') === 'c' &&
            !output.willValidate && output.validity.customError && !output.validity.valid &&
            output.validationMessage === '' && output.checkValidity() && output.reportValidity();
    "#,
        )
        .unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}
