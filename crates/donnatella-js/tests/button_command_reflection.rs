use donnatella_js::JsEngine;

#[test]
fn button_command_and_target_reflection_follow_live_tree_and_identity() {
    let doc = donnatella_html::parse_document(
        "<button id=button commandfor=target></button><div id=target></div><div id=host></div>",
    );
    let mut engine = JsEngine::new(doc).unwrap();
    let result = engine.eval(r#"(() => {
        const button = document.getElementById('button');
        const target = document.getElementById('target');
        function check(v, message) { if (!v) throw new Error(message); }
        check(button.commandForElement === target, 'id target');
        for (const [input, expected] of [
            ['sHoW-MoDaL','show-modal'], ['ClOsE','close'], ['REQUEST-CLOSE','request-close'],
            ['ToGgLe-PoPoVeR','toggle-popover'], ['--MyCommand','--MyCommand'], ['invalid',''],
        ]) {
            button.command = input;
            check(button.getAttribute('command') === input && button.command === expected, 'command ' + input);
        }
        button.commandForElement = target;
        check(button.getAttribute('commandfor') === '' && button.commandForElement === target, 'explicit target');
        button.setAttribute('commandfor', '');
        check(button.commandForElement === null, 'identical set clears explicit target');
        button.commandForElement = target;
        const host = document.getElementById('host');
        const shadow = host.attachShadow({mode:'open'});
        const child = document.createElement('button');
        const inner = document.createElement('div');
        shadow.appendChild(child); shadow.appendChild(inner);
        child.commandForElement = host;
        check(child.commandForElement === host, 'shadow button to host');
        child.commandForElement = target;
        check(child.commandForElement === target, 'shadow button to outer tree');
        button.commandForElement = inner;
        check(button.commandForElement === null, 'outer button to shadow target');
        button.commandForElement = target;
        const other = document.implementation.createHTMLDocument('other');
        other.adoptNode(target);
        check(button.commandForElement === null, 'adopted target is inaccessible');
        document.adoptNode(target); document.body.appendChild(target);
        check(button.commandForElement === target, 'adopted target returns to tree');
        button.commandForElement = null;
        check(!button.hasAttribute('commandfor') && button.commandForElement === null, 'null clears');
        try { button.commandForElement = {}; throw Error('expected type error'); }
        catch (e) { check(e instanceof TypeError, 'bad target'); }
        const get = Object.getOwnPropertyDescriptor(HTMLButtonElement.prototype, 'commandForElement').get;
        try { get.call(host); throw Error('expected receiver error'); }
        catch (e) { check(e instanceof TypeError, 'wrong receiver'); }
        return true;
    })()"#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn commands_dispatch_before_applying_dialog_defaults() {
    let mut doc = donnatella_html::parse(
        r#"
        <dialog id="panel"><button id="close" commandfor="panel" command="request-close" value="done">Close</button></dialog>
        <button id="open" commandfor="panel" command="SHOW-MODAL">Open</button>
        <button id="custom" commandfor="target" command="--KeepCase">Custom</button>
        <button id="invalid" commandfor="target" command="close">Invalid</button>
        <div id="target"></div>
    "#,
    );
    doc.set_url(Some("https://example.test/".to_owned()));
    let mut engine = donnatella_js::JsEngine::new(doc).unwrap();
    let result = engine.eval(r#"
        const open = document.getElementById('open'), close = document.getElementById('close');
        const panel = document.getElementById('panel'), target = document.getElementById('target');
        let commands = [], received;
        panel.addEventListener('command', event => {
          commands.push([event.command, event.source, event.isTrusted, event.cancelable, event.bubbles]);
        });
        panel.addEventListener('command', event => event.preventDefault(), {once: true});
        open.click();
        if (panel.open || commands.length !== 1) throw Error('canceled command');
        open.click();
        if (!panel.open || !commands[1][2] || !commands[1][3] || commands[1][4] || commands[1][1] !== open)
          throw Error('show-modal');
        panel.addEventListener('cancel', event => event.preventDefault(), {once: true});
        close.click();
        if (!panel.open) throw Error('canceled close request');
        close.click();
        if (panel.open || panel.returnValue !== 'done' || commands[3][1] !== close)
          throw Error('request-close');
        target.addEventListener('command', event => { received = event; });
        document.getElementById('invalid').click();
        if (received !== undefined) throw Error('invalid target dispatched');
        document.getElementById('custom').click();
        const custom = document.getElementById('custom');
        if (!(received instanceof CommandEvent) || !(received instanceof Event) ||
              received.command !== '--KeepCase' || received.source !== custom || received.target !== target ||
              !received.isTrusted)
          throw Error('custom command shape');
        target.dispatchEvent(received);
        !received.isTrusted && new CommandEvent('test', {command: null}).command === 'null';
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn command_dialog_toggle_events_keep_the_source_until_dispatch() {
    let html = r#"
        <button id="open" command="show-modal" commandfor="panel">Open</button>
        <dialog id="panel"><button id="close" command="close" commandfor="panel">Close</button></dialog>
    "#;
    let mut engine = donnatella_js::JsEngine::new(donnatella_html::parse(html)).unwrap();
    engine
        .eval(
            r#"
        const dialog = document.getElementById('panel');
        const opener = document.getElementById('open');
        const closer = document.getElementById('close');
        const sources = [];
        for (const kind of ['beforetoggle', 'toggle']) {
          dialog.addEventListener(kind, event => sources.push(event.source));
        }
        opener.click();
    "#,
        )
        .unwrap();
    engine.pump_timers_until_quiet(5).unwrap();
    engine.eval("closer.click();").unwrap();
    engine.pump_timers_until_quiet(5).unwrap();
    engine.eval("dialog.showModal();").unwrap();
    engine.pump_timers_until_quiet(5).unwrap();
    let result = engine.eval(r#"
        sources.length === 6 && sources[0] === opener && sources[1] === opener &&
        sources[2] === closer && sources[3] === closer && sources[4] === null && sources[5] === null;
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}
