use std::rc::Rc;

use boa_engine::{JsValue, Source, js_string, property::Attribute, realm::Realm};

use crate::{DomHost, JsEngine, bindings};

use super::{list_events, playback};

fn two_media_realms() -> (JsEngine, Rc<DomHost>, Realm) {
    let markup = "<video id='media'></video>";
    let mut engine = JsEngine::new(donnatella_html::parse(markup)).unwrap();
    let host = DomHost::new(donnatella_html::parse(markup));
    let realm = engine.ctx.create_realm().unwrap();
    let parent = engine.ctx.enter_realm(realm.clone());
    let doc = bindings::install(&host, false, &mut engine.ctx).unwrap();
    engine.ctx.enter_realm(parent);
    engine
        .ctx
        .register_global_property(js_string!("childDocument"), doc, Attribute::READONLY)
        .unwrap();
    (engine, host, realm)
}

fn eval_child(engine: &mut JsEngine, realm: &Realm, source: &str) -> JsValue {
    let parent = engine.ctx.enter_realm(realm.clone());
    let result = engine.ctx.eval(Source::from_bytes(source));
    engine.ctx.enter_realm(parent);
    result.unwrap()
}

#[test]
fn queued_track_events_follow_an_adopted_media_element() {
    let (mut engine, _child, realm) = two_media_realms();
    eval_child(
        &mut engine,
        &realm,
        r#"
        var video = document.getElementById('media'), list = video.textTracks, seen = [];
        list.addEventListener('addtrack', event => {
            seen.push(event instanceof video.ownerDocument.defaultView.TrackEvent &&
                event.target === list && event.track === track);
        });
        var track = video.addTextTrack('captions');
    "#,
    );
    assert_eq!(
        engine
            .eval(
                r#"
        var adopted = childDocument.getElementById('media'), saved = adopted.textTracks;
        document.body.append(document.adoptNode(adopted));
        adopted.textTracks === saved && saved.length === 1;
    "#
            )
            .unwrap()
            .as_boolean(),
        Some(true)
    );

    let host = engine.host.clone();
    assert_eq!(list_events::pump(&host, &mut engine.ctx).unwrap(), 1);
    assert_eq!(
        eval_child(&mut engine, &realm, "seen.length === 1 && seen[0]").as_boolean(),
        Some(true)
    );
}

#[test]
fn realm_playback_clocks_do_not_collide_or_clear_adopted_track_cues() {
    let (mut engine, child, realm) = two_media_realms();
    let host = engine.host.clone();
    let parent_media = host.doc.borrow().get_element_by_id("media").unwrap();
    let child_media = child.doc.borrow().get_element_by_id("media").unwrap();
    assert_eq!(parent_media, child_media);
    let script = r#"
        var video = document.getElementById('media'), caption = video.addTextTrack('captions');
        caption.mode = 'showing';
        caption.addCue(new VTTCue(0, 2, 'sample'));
    "#;
    engine.eval(script).unwrap();
    eval_child(&mut engine, &realm, script);

    let sample = |node, seconds| {
        Some(playback::Sample {
            node,
            seconds,
            playing: true,
            ended: false,
            discontinuity: false,
        })
    };
    playback::update(&host, sample(parent_media, 3.0), &mut engine.ctx).unwrap();
    playback::update(&child, sample(child_media, 1.0), &mut engine.ctx).unwrap();
    assert!(
        playback::caption_frame(&host, parent_media, &mut engine.ctx)
            .unwrap()
            .cues
            .is_empty()
    );
    assert_eq!(
        playback::caption_frame(&child, child_media, &mut engine.ctx)
            .unwrap()
            .cues
            .len(),
        1
    );

    engine
        .eval(
            r#"
        var adopted = childDocument.getElementById('media');
        adopted.id = 'adopted';
        document.body.append(document.adoptNode(adopted));
    "#,
        )
        .unwrap();
    let adopted = host.doc.borrow().get_element_by_id("adopted").unwrap();
    playback::update(&host, sample(adopted, 1.0), &mut engine.ctx).unwrap();
    playback::refresh(&child, &mut engine.ctx).unwrap();
    assert_eq!(
        playback::caption_frame(&host, adopted, &mut engine.ctx)
            .unwrap()
            .cues
            .len(),
        1
    );
    assert_eq!(
        eval_child(&mut engine, &realm, "caption.activeCues.length === 1").as_boolean(),
        Some(true)
    );
}
