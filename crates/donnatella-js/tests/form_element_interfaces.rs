use donnatella_js::JsEngine;

#[test]
fn form_element_interfaces_are_branded_in_html4_html5_and_xhtml() {
    let source = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Form elements</title></head>
        <body><form id="f"><output id="out" for="q">Default</output><input id="q" list="suggestions" />
        <datalist id="suggestions"><option id="sug">Example</option></datalist>
        <select id="choices"><optgroup id="group" label="Group"><option id="choice">One</option></optgroup></select>
        <label id="label" for="p">Progress</label><progress id="p" max="5"></progress>
        <meter id="m" min="-5" max="5"></meter></form></body></html>"#;
    let mut xhtml = donnatella_xml::parse(source).unwrap();
    xhtml.content_type = Some("application/xhtml+xml");
    for document in [
        donnatella_html::parse_with_mode(source, donnatella_html::ParserMode::Html4),
        donnatella_html::parse(source),
        xhtml,
    ] {
        let mut engine = JsEngine::new(document).unwrap();
        engine.eval(r#"
            function byId(id) { return document.getElementById(id); }
            function expect(ok, explanation) { if (!ok) throw new Error(explanation); }
            function branded(node, constructor, property) {
                expect(node instanceof constructor && !Object.hasOwn(node, property), constructor.name);
                const getter = Object.getOwnPropertyDescriptor(constructor.prototype, property).get;
                expect(typeof getter === "function" && getter.call(node) === node[property], property);
                let wrongReceiver = false;
                try { getter.call(Object.create(constructor.prototype)); }
                catch (error) { wrongReceiver = error instanceof TypeError; }
                expect(wrongReceiver, "wrong receiver for " + property);
            }

            const f = byId("f"), output = byId("out"), p = byId("p"), m = byId("m");
            const list = byId("suggestions"), group = byId("group"), choice = byId("choice");
            branded(output, HTMLOutputElement, "defaultValue");
            branded(p, HTMLProgressElement, "position");
            branded(m, HTMLMeterElement, "optimum");
            branded(list, HTMLDataListElement, "options");
            branded(group, HTMLOptGroupElement, "disabled");
            branded(choice, HTMLOptionElement, "text");

            const labels = p.labels;
            expect(labels instanceof NodeList && labels === p.labels && labels.item(0) === byId("label"), "gauge labels");
            byId("label").htmlFor = "m";
            expect(labels.length === 0 && m.labels[0] === byId("label"), "live gauge labels");
            p.value = 9;
            expect(p.value === 5 && p.position === 1, "progress range");
            m.value = -8;
            expect(m.value === -5 && m.optimum === 0, "meter range");

            const validity = output.validity;
            const tokens = output.htmlFor;
            expect(output.form === f && output.type === "output" && String(tokens) === "q", "output association");
            output.htmlFor = "q choice";
            expect(output.htmlFor === tokens && tokens.length === 2, "output label-token forwarding");
            output.setCustomValidity("ignored by validation");
            expect(output.validity === validity && validity.customError && !output.willValidate &&
                output.checkValidity() && output.reportValidity() && output.validationMessage === "", "output validation");
            output.value = "Changed";
            f.reset();
            expect(output.value === "Default", "form reset restores output");

            const options = list.options;
            const option = document.createElement("option");
            option.value = "identifier";
            option.text = "  displayed  ";
            option.label = "Explicit";
            list.appendChild(option);
            expect(options === list.options && options instanceof HTMLCollection && options[1] === option &&
                byId("q").list === list && option.form === null, "datalist collection and ownership");
            expect(option.label === "Explicit" && option.text === "displayed" && option.value === "identifier",
                "distinct option label, text, and value");

            group.disabled = true;
            group.label = "Renamed";
            expect(group.hasAttribute("disabled") && group.getAttribute("label") === "Renamed" &&
                choice.form === f && choice.matches(":disabled"), "optgroup state and option ownership");
        "#).unwrap();
    }
}
