use donnatella_js::JsEngine;

#[test]
fn checkable_activation_updates_only_live_state_and_restores_cancelled_clicks() {
    let doc = donnatella_html::parse(
        "<form><input id=c type=checkbox name=c checked>
        <input id=a type=radio name=r checked value=a><input id=b type=radio name=r value=b></form>",
    );
    let mut engine = JsEngine::new(doc).unwrap();
    let result = engine.eval(
        r#"
        const c = document.getElementById("c");
        const a = document.getElementById("a"), b = document.getElementById("b");
        const form = c.form;
        let events = [];
        c.indeterminate = true;
        c.addEventListener("click", e => {
            events.push([c.checked, c.indeterminate, c.matches(":checked"), e.isTrusted].join(","));
            e.preventDefault();
        }, {once:true});
        c.click();
        if (!c.checked || !c.indeterminate || !c.matches(":indeterminate") ||
            events.join(";") !== "false,false,false,false") throw Error("checkbox cancellation");
        const notifications = [];
        c.oninput = e => notifications.push(e.type, e.isTrusted, e.composed);
        c.onchange = e => notifications.push(e.type, e.isTrusted, e.composed);
        c.click();
        if (notifications.join(",") !== "input,true,true,change,true,false")
            throw Error("event handler properties");
        if (c.checked || c.indeterminate || !c.defaultChecked || !c.hasAttribute("checked") ||
            new FormData(form).has("c")) throw Error("live checkbox state");
        c.defaultChecked = false;
        c.defaultChecked = true;
        if (c.checked || c.cloneNode().checked) throw Error("dirty checkedness");
        b.addEventListener("click", e => {
            if (a.checked || !b.checked) events.push("invalid radio pre-activation");
            e.preventDefault();
        }, {once:true});
        if (b.dispatchEvent(new MouseEvent("click", {cancelable:true})) ||
            !a.checked || b.checked || events.length !== 1) throw Error("radio cancellation");
        b.click();
        if (a.checked || !a.defaultChecked || !b.checked ||
            new FormData(form).get("r") !== "b") throw Error("successful radio activation");
        form.reset();
        if (!c.checked || !a.checked || b.checked) throw Error("form reset");
        c.defaultChecked = false;
        if (c.checked) throw Error("clean checkedness");
        true;
    "#,
    );
    match result {
        Ok(value) => assert!(value.to_boolean()),
        Err(error) => {
            let value = error.into_opaque(&mut engine.ctx).unwrap();
            panic!(
                "{}",
                value
                    .to_string(&mut engine.ctx)
                    .unwrap()
                    .to_std_string_escaped()
            );
        }
    }
}
