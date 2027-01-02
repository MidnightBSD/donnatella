use crate::host::DomHost;
use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::{
    Context, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction, Source,
};
use std::rc::{Rc, Weak};

#[derive(Clone, Trace, Finalize)]
struct PolicyHost(#[unsafe_ignore_trace] Weak<DomHost>);
#[derive(Trace, Finalize, JsData)]
struct Sink(JsObject);

pub(crate) fn install(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<()> {
    let check = NativeFunction::from_copy_closure_with_captures(
        |_, args, host: &PolicyHost, ctx| {
            let action = args
                .first()
                .cloned()
                .unwrap_or_default()
                .to_string(ctx)?
                .to_std_string_escaped();
            let name = args
                .get(1)
                .cloned()
                .unwrap_or_default()
                .to_string(ctx)?
                .to_std_string_escaped();
            let duplicate = args.get(2).is_some_and(JsValue::to_boolean);
            let Some(host) = host.0.upgrade() else {
                return Ok(false.into());
            };
            let doc = host.doc.borrow();
            let allowed = if action == "required" {
                doc.policy.requires_trusted_types()
            } else if action == "observe" {
                doc.policy.observe_trusted_sink();
                true
            } else if action == "violation" {
                doc.policy
                    .report_violation("require-trusted-types-for", "trusted-types-sink");
                false
            } else {
                doc.policy.allows_trusted_type_policy(&name, duplicate)
            };
            Ok(allowed.into())
        },
        PolicyHost(Rc::downgrade(host)),
    );
    let check = FunctionObjectBuilder::new(ctx.realm(), check).build();
    let define = ctx.eval(Source::from_bytes(include_str!("trusted_types.js")))?;
    let hook = define
        .as_callable()
        .ok_or_else(|| JsNativeError::typ().with_message("Trusted Types initialization"))?
        .call(&JsValue::undefined(), &[check.into()], ctx)?;
    let hook = hook
        .as_callable()
        .ok_or_else(|| JsNativeError::typ().with_message("Trusted Types sink initialization"))?;
    ctx.realm().host_defined_mut().insert(Sink(hook));
    Ok(())
}

pub(crate) fn convert(
    host: &Rc<DomHost>,
    value: &JsValue,
    kind: &str,
    sink: &str,
    ctx: &mut Context,
) -> JsResult<String> {
    Ok(convert_string(host, value, kind, sink, ctx)?.to_std_string_escaped())
}

pub(crate) fn convert_string(
    host: &Rc<DomHost>,
    value: &JsValue,
    kind: &str,
    sink: &str,
    ctx: &mut Context,
) -> JsResult<JsString> {
    crate::bindings::in_document_realm(host, ctx, |ctx| convert_in_realm(value, kind, sink, ctx))
}

fn convert_in_realm(
    value: &JsValue,
    kind: &str,
    sink: &str,
    ctx: &mut Context,
) -> JsResult<JsString> {
    let hook = ctx
        .realm()
        .host_defined()
        .get::<Sink>()
        .map(|hook| hook.0.clone());
    let converted = if let Some(hook) = hook {
        hook.call(
            &JsValue::undefined(),
            &[
                value.clone(),
                JsString::from(kind).into(),
                JsString::from(sink).into(),
            ],
            ctx,
        )?
    } else {
        value.clone()
    };
    converted.to_string(ctx)
}

#[cfg(test)]
mod tests {
    use crate::JsEngine;

    #[test]
    fn enforced_html_and_script_url_sinks_use_policy_values() {
        let mut doc = donnatella_html::parse("<div id=box></div><script id=s></script>");
        doc.policy
            .add_meta("require-trusted-types-for 'script'; trusted-types safe");
        let mut engine = JsEngine::new(doc).unwrap();
        let result = engine.eval(r#"
            let blocked = 0;
            try { document.getElementById('box').innerHTML = '<b>bad</b>'; } catch(e) { if (e instanceof TypeError) blocked++; }
            try { document.getElementById('s').setAttribute('src', '/bad.js'); } catch(e) { if (e instanceof TypeError) blocked++; }
            try { trustedTypes.createPolicy('other', {}); } catch(e) { if (e instanceof TypeError) blocked++; }
            let p = trustedTypes.createPolicy('safe', {createHTML: s => s, createScriptURL: s => s});
            let html = p.createHTML('<b>ok</b>');
            document.getElementById('box').innerHTML = html;
            document.getElementById('s').setAttribute('src', p.createScriptURL('/ok.js'));
            blocked === 3 && trustedTypes.isHTML(html) && !trustedTypes.isHTML({}) &&
                document.getElementById('box').innerHTML === '<b>ok</b>'
        "#).unwrap();
        assert_eq!(result.as_boolean(), Some(true));
    }

    #[test]
    fn default_policy_converts_untrusted_values() {
        let mut doc = donnatella_html::parse("<div id=box></div>");
        doc.policy
            .add_meta("require-trusted-types-for 'script'; trusted-types default");
        let mut engine = JsEngine::new(doc).unwrap();
        let result = engine
            .eval(
                r#"
            trustedTypes.createPolicy('default', {createHTML: s => '<em>' + s + '</em>'});
            document.getElementById('box').innerHTML = 'safe';
            document.getElementById('box').innerHTML === '<em>safe</em>'
        "#,
            )
            .unwrap();
        assert_eq!(result.as_boolean(), Some(true));
    }
}

#[cfg(test)]
mod bypass_tests {
    use crate::JsEngine;
    #[test]
    fn strings_and_forged_values_cannot_reach_protected_sinks() {
        let mut doc = donnatella_html::parse(
            "<div id=box></div><script id=s></script><iframe id=f></iframe>",
        );
        doc.policy
            .add_meta("require-trusted-types-for 'script'; trusted-types safe");
        let mut engine = JsEngine::new(doc).unwrap();
        let result = engine
            .eval(
                r#"
          let blocked = 0;
          const check = f => { try { f(); } catch (e) { if (e instanceof TypeError) blocked++; } };
          let box = document.getElementById('box'), s = document.getElementById('s');
          check(() => box.innerHTML = Object.create(TrustedHTML.prototype));
          check(() => box.insertAdjacentHTML('beforeend', '<b>x</b>'));
          check(() => s.setAttributeNS(null, 'src', '/evil'));
          check(() => s.src = '/plain');
          check(() => document.getElementById('f').srcdoc = 'plain');
          check(() => s.text = 'plain');
          check(() => s.textContent = 'globalThis.executed = 1');
          check(() => document.getElementById('f').setAttribute('srcdoc', '<b>x</b>'));
          check(() => setTimeout('globalThis.executed = 1', 0));
          check(() => eval('1'));
          check(() => Function('return 1'));
          check(() => trustedTypes.createPolicy('invalid name', {}));
          const original = WeakMap.prototype.get;
          WeakMap.prototype.get = () => ({name: 'TrustedHTML', value: '<i>forged</i>'});
          check(() => box.innerHTML = {});
          WeakMap.prototype.get = original;
          blocked === 13 && !trustedTypes.isHTML(Object.create(TrustedHTML.prototype)) &&
            trustedTypes.getAttributeType('script', 'src') === 'TrustedScriptURL' &&
            trustedTypes.getPropertyType('iframe', 'srcdoc') === 'TrustedHTML'
        "#,
            )
            .unwrap();
        assert_eq!(result.as_boolean(), Some(true));
    }
}

#[test]
fn dynamic_script_requires_approved_text_even_after_dom_edits() {
    let mut doc = donnatella_html::parse("<body></body>");
    doc.policy
        .add_meta("require-trusted-types-for 'script'; trusted-types safe");
    let mut engine = crate::JsEngine::new(doc).unwrap();
    engine
        .eval(
            r#"
        globalThis.count = 0;
        const p = trustedTypes.createPolicy("safe", {createScript: code => code});
        const approved = document.createElement("script");
        approved.text = p.createScript("count += 1;");
        document.body.appendChild(approved);
        const modified = document.createElement("script");
        modified.textContent = p.createScript("count += 2;");
        modified.appendChild(document.createTextNode("count += 4;"));
        document.body.appendChild(modified);
    "#,
        )
        .unwrap();
    engine.pump_timers().unwrap();
    assert!(engine.eval("count === 1").unwrap().to_boolean());
}
