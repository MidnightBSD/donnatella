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
// Pinned WPT: html/semantics/forms/the-input-element/selection.html
// requires email inputs to support select() but not the variable-range APIs.
fn email_select_selects_text_without_exposing_range_apis() {
    let mut js = JsEngine::new(donnatella_html::parse(
        "<input id=e type=email value=first@example.test>",
    ))
    .unwrap();
    assert!(js.eval(r#"
        const email = document.getElementById('e');
        if (email.selectionStart !== null || email.selectionEnd !== null || email.selectionDirection !== null)
            throw Error('email range getters must be unavailable');
        email.select();
        for (const action of [
            () => { email.selectionStart = 0; },
            () => email.setSelectionRange(0, 1),
            () => email.setRangeText('x'),
        ]) {
            try { action(); throw Error('email range method unexpectedly succeeded'); }
            catch (error) {
                if (!(error instanceof DOMException) || error.name !== 'InvalidStateError') throw error;
            }
        }
        true
    "#).unwrap().to_boolean());
    let email = js.host.doc.borrow().get_element_by_id("e").unwrap();
    let selection = js.host.doc.borrow().text_selection(email).unwrap();
    assert_eq!(selection.start, 0);
    assert_eq!(
        selection.end,
        "first@example.test".encode_utf16().count() as u32
    );
    assert!(js.host.doc.borrow().text_selection_range(email).is_none());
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

#[test]
fn leaving_the_email_type_puts_the_cursor_at_the_start() {
    let mut js = JsEngine::new(donnatella_html::parse("<input id=e type=email>")).unwrap();
    js.eval(r#"
        const field = document.getElementById('e');
        for (const leave of [() => { field.type = 'text'; }, () => field.removeAttribute('type')]) {
            field.type = 'email';
            field.value = 'first@example.test';
            leave();
            if (field.selectionStart !== 0 || field.selectionEnd !== 0) throw Error('cursor ' + field.selectionStart);
        }
    "#).unwrap();
}

#[test]
fn ranges_follow_changes_to_the_tree_and_to_text() {
    let mut js = JsEngine::new(donnatella_html::parse("<div id=d><p>one</p><p>two</p></div>")).unwrap();
    js.eval(r#"
        const div = document.getElementById('d');
        const text = div.firstChild.firstChild;
        const inText = document.createRange();
        inText.setStart(text, 1);
        inText.setEnd(text, 3);
        const around = document.createRange();
        around.setStart(div, 1);
        around.setEnd(div, 2);
        const expect = (range, ...wanted) => {
            const got = [range.startContainer, range.startOffset, range.endContainer, range.endOffset];
            if (got.some((value, at) => value !== wanted[at])) throw Error('range ' + got);
        };
        text.insertData(0, '__');
        expect(inText, text, 3, text, 5);
        text.deleteData(0, 4);
        expect(inText, text, 0, text, 1);
        div.insertBefore(document.createElement('hr'), div.firstChild);
        expect(around, div, 2, div, 3);
        div.firstChild.remove();
        expect(around, div, 1, div, 2);
        const rest = text.splitText(0);
        // only offsets past the split point move to the new node
        expect(inText, text, 0, rest, 1);
        div.firstChild.remove();
        expect(inText, div, 0, div, 0);
        expect(around, div, 0, div, 1);
        text.data = 'x';
    "#).unwrap();
}
