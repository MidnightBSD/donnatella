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

#[test]
fn radio_reassociation_uses_the_final_form_owner() {
    let doc = donnatella_html::parse(
        "<form id=owner></form><form id=owner><input id=peer type=radio name=g></form>
         <input id=moving type=radio name=g form=owner><input id=ownerless type=radio name=g>",
    );
    let mut engine = JsEngine::new(doc).unwrap();
    let result = engine.eval(r#"
        const [first, second] = document.querySelectorAll("form");
        const moving = document.getElementById("moving");
        const peer = document.getElementById("peer");
        const ownerless = document.getElementById("ownerless");
        peer.checked = moving.checked = ownerless.checked = true;
        first.id = "old";
        const renamed = moving.form === second && moving.checked && !peer.checked && ownerless.checked;

        const blocker = document.createElement("div");
        blocker.id = "owner";
        document.body.insertBefore(blocker, second);
        const blocked = moving.form === null && moving.checked && !ownerless.checked;
        peer.checked = true;
        blocker.remove();
        const restored = moving.form === second && moving.checked && !peer.checked;

        const subtree = document.createElement("div");
        subtree.innerHTML = '<form><input class=ancestor type=radio name=g>' +
          '<input class=outside type=radio name=g form=owner></form>' +
          '<input class=unrelated type=radio name=g>';
        document.body.appendChild(subtree);
        const [ancestor, outside, unrelated] = subtree.querySelectorAll("input");
        ancestor.checked = outside.checked = unrelated.checked = true;
        subtree.remove();
        const detached = outside.form === ancestor.form && outside.checked &&
          !ancestor.checked && unrelated.checked;
        [renamed, blocked, restored, detached].join(",");
    "#).unwrap();
    assert_eq!(result.as_string().unwrap().to_std_string_escaped(), "true,true,true,true");
}

#[test]
fn foster_parented_radio_does_not_join_the_ownerless_group() {
    let doc = donnatella_html::parse(
        "<input id=outside type=radio name=g checked>
         <table><form id=f><input id=inside type=radio name=g checked></table>",
    );
    let inside = doc.get_element_by_id("inside").unwrap();
    let outside = doc.get_element_by_id("outside").unwrap();
    let form = doc.get_element_by_id("f").unwrap();
    assert_eq!(doc.form_owner(inside), Some(form));
    assert_eq!(doc.form_owner(outside), None);
    assert!(doc.input_checked(inside));
    assert!(doc.input_checked(outside));
}

#[test]
fn scripted_labels_forward_click_and_focus_to_the_current_control() {
    let doc = donnatella_html::parse(
        "<label id=label for=a><span id=caption>Pick</span><button id=inside>Other</button></label>
         <input id=a type=checkbox><input id=b type=checkbox>",
    );
    let mut engine = JsEngine::new(doc).unwrap();
    let result = engine.eval(r#"
        const label = document.getElementById("label");
        const caption = document.getElementById("caption");
        const inside = document.getElementById("inside");
        const a = document.getElementById("a"), b = document.getElementById("b");

        label.addEventListener("click", () => label.htmlFor = "b", {once:true});
        caption.dispatchEvent(new MouseEvent("click", {bubbles:true, cancelable:true}));
        const followedNewTarget = !a.checked && b.checked;

        inside.click();
        caption.dispatchEvent(new MouseEvent("click"));
        label.addEventListener("click", event => event.preventDefault(), {once:true});
        label.click();
        const prevented = b.checked;
        label.click();
        const toggled = !b.checked;

        label.focus();
        const forwardedFocus = document.activeElement === b;
        label.tabIndex = -1;
        label.focus();
        const ownFocus = document.activeElement === label;
        [followedNewTarget, prevented, toggled, forwardedFocus, ownFocus].join(",");
    "#).unwrap();
    assert_eq!(result.as_string().unwrap().to_std_string_escaped(), "true,true,true,true,true");
}
