use donnatella_js::JsEngine;

#[test]
fn selection_uses_live_values_and_utf16_offsets() {
    let mut js = JsEngine::new(donnatella_html::parse(
        "<form id=f><input id=i name=entry value=seed><textarea id=t>seed</textarea></form>",
    ))
    .unwrap();
    js.eval(r#"
        const form = document.getElementById('f');
        const field = document.getElementById('i');
        const textarea = document.getElementById('t');
        if (!Object.hasOwn(HTMLInputElement.prototype, 'setRangeText') ||
            !Object.hasOwn(HTMLTextAreaElement.prototype, 'selectionStart')) throw Error('Prototype');
        for (const control of [field, textarea]) {
            control.value = 'A🙂B';
            if (control.selectionStart !== 4 || control.selectionEnd !== 4) throw Error('Initial caret');
            control.setSelectionRange(1, 3, 'backward');
            if (control.selectionDirection !== 'backward') throw Error('Direction');
            control.setRangeText('xy', control.selectionStart, control.selectionEnd, 'select');
            if (control.value !== 'AxyB' || control.selectionStart !== 1 || control.selectionEnd !== 3 ||
                control.selectionDirection !== 'none' || control.defaultValue !== 'seed') throw Error('Replacement');
        }
        if (new FormData(form).get('entry') !== 'AxyB') throw Error('Successful control value');
        field.setSelectionRange(1, 2);
        form.reset();
        if (field.value !== 'seed' || field.selectionStart !== 1 || field.selectionEnd !== 2 ||
            textarea.value !== 'seed') throw Error('Form reset');

        field.type = 'number';
        if (field.selectionStart !== null || field.selectionEnd !== null || field.selectionDirection !== null)
            throw Error('Unsupported type getters');
        try { field.setSelectionRange(0, 0); throw Error('Unsupported type accepted'); }
        catch (error) { if (!(error instanceof DOMException) || error.name !== 'InvalidStateError') throw error; }
        field.select();
        try { textarea.setRangeText('x', 2, 1); throw Error('Reversed range accepted'); }
        catch (error) { if (!(error instanceof DOMException) || error.name !== 'IndexSizeError') throw error; }
        textarea.defaultValue = 'later';
        if (textarea.value !== 'seed') throw Error('Range replacement sets the dirty flag');
    "#).unwrap();
}

#[test]
fn selection_tasks_bubble_and_follow_the_node_after_adoption() {
    let mut js = JsEngine::new(donnatella_html::parse("<textarea id=t>sample</textarea>")).unwrap();
    js.eval(r#"
        const field = document.getElementById('t');
        const dest = document.implementation.createHTMLDocument('Target');
        const events = [];
        dest.body.addEventListener('select', event => {
            if (event.target === field && event.isTrusted && event.bubbles && !event.cancelable)
                events.push('bubble');
        });
        field.onselect = event => events.push(event.target === field ? 'select' : 'wrong target');
        field.onselectionchange = () => events.push('selectionchange');
        field.setSelectionRange(1, 3, 'backward');
        field.setSelectionRange(1, 3, 'backward');
        dest.body.append(field);
        if (events.length || field.ownerDocument !== dest || field.selectionStart !== 1 || field.selectionEnd !== 3)
            throw Error('Expected an asynchronous event and preserved text selection');
    "#).unwrap();
    assert!(js.pump_timers().unwrap() >= 2);
    let result = js.eval("events.join(',')").unwrap();
    assert_eq!(
        result.as_string().unwrap().to_std_string_lossy(),
        "selectionchange,select,bubble"
    );
}
