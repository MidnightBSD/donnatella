//! HTMLMarqueeElement controls.

use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::PropertyDescriptor;
use boa_engine::{Context, JsArgs, JsObject, JsResult, JsValue, js_string};

use super::{ElCap, ElementGetter, metadata::{self, Interface}};

pub(super) fn install(prototype: &JsObject, ctx: &mut Context) -> JsResult<()> {
    metadata::install_accessors(
        prototype, Interface::Marquee, &[("loop", loop_count, Some(set_loop_count))], ctx,
    )?;
    for (name, method) in [("start", start as ElementGetter), ("stop", stop)] {
        let function = FunctionObjectBuilder::new(
            ctx.realm(), metadata::bound_method(Interface::Marquee, method),
        ).name(js_string!(name)).build();
        prototype.define_property_or_throw(js_string!(name), PropertyDescriptor::builder()
            .value(function).writable(true).enumerable(true).configurable(true).build(), ctx)?;
    }
    Ok(())
}

fn loop_count(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult<JsValue> {
    Ok(cap.host.doc.borrow().marquee_loop_count(cap.node).into())
}

fn set_loop_count(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let count = args.get_or_undefined(0).to_i32(ctx)?;
    let cap = cap.current();
    let mut doc = cap.host.doc.borrow_mut();
    if (count == -1 || count > 0) && count != doc.marquee_loop_count(cap.node) {
        doc.set_attribute(cap.node, "loop", &count.to_string());
        drop(doc);
        cap.host.mark_dirty();
    }
    Ok(JsValue::undefined())
}

fn start(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult<JsValue> {
    set_running(cap, true);
    Ok(JsValue::undefined())
}

fn stop(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult<JsValue> {
    set_running(cap, false);
    Ok(JsValue::undefined())
}

fn set_running(cap: &ElCap, running: bool) {
    if cap.host.doc.borrow_mut().set_marquee_running(cap.node, running) {
        cap.host.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn start_and_stop_update_the_element_state_and_effective_settings() {
        let doc = donnatella_html::parse_document(
            "<marquee id=m behavior=AlTeRnAtE direction=UP scrolldelay=5></marquee>",
        );
        let node = doc.get_element_by_id("m").unwrap();
        let mut engine = crate::JsEngine::new(doc).unwrap();
        assert!(engine.host.doc.borrow().marquee_is_running(node));
        assert_eq!(engine.host.doc.borrow().marquee(node).unwrap(), donnatella_dom::MarqueeSettings {
            behavior: donnatella_dom::MarqueeBehavior::Alternate,
            direction: donnatella_dom::MarqueeDirection::Up,
            delay_ms: 60, distance_px: 6, loop_count: -1,
        });
        engine.eval("const m = document.getElementById('m'); m.stop(); m.stop();").unwrap();
        assert!(!engine.host.doc.borrow().marquee_is_running(node));
        engine.eval("m.trueSpeed = true; m.scrollAmount = 0; m.loop = 2; m.start();").unwrap();
        let doc = engine.host.doc.borrow();
        assert!(doc.marquee_is_running(node));
        let settings = doc.marquee(node).unwrap();
        assert_eq!((settings.delay_ms, settings.distance_px, settings.loop_count), (5, 0, 2));
    }

    #[test]
    fn marquee_space_hints_remain_visible_through_computed_inline_block_margins() {
        let doc = donnatella_html::parse_document(
            "<marquee id=m width=160 hspace=7 vspace=11>Text</marquee>",
        );
        let mut engine = crate::JsEngine::new(doc).unwrap();
        let value = engine.eval(r#"
            const style = getComputedStyle(document.getElementById("m"));
            [style.marginTop, style.marginRight, style.marginBottom, style.marginLeft].join(" ")
        "#).unwrap();
        assert_eq!(value.as_string().unwrap().to_std_string_escaped(), "11px 7px 11px 7px");
    }
}
