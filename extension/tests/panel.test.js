// tier: unit
const test = require("node:test");
const assert = require("node:assert/strict");
const { load, makeDocument } = require("./dom.js");

// regression: D251
test("Escape cancels a working turn after dialogs and overlays get priority", () => {
    const document = makeDocument();
    const handlers = [];
    const messages = [];
    const appEl = document.createElement("main");
    let overlay = false;
    document.addEventListener = (type, fn) => { if (type === "keydown") handlers.push(fn); };
    const view = load(["panel.js"], {
        document, appEl,
        $: id => document.getElementById(id),
        el: tag => document.createElement(tag),
        matchMedia: () => ({ addEventListener() {} }),
        window: { addEventListener() {} },
        ResizeObserver: class { observe() {} },
        chrome: { runtime: { connect: () => ({
            onMessage: { addListener() {} },
            onDisconnect: { addListener() {} },
            postMessage: message => messages.push(message.t),
        }) } },
        loadExtensionPrefs() {},
        cycleTheme() {},
        renderTheme() {},
        overlayOpen: () => overlay,
        closeOverlay: () => { overlay = false; },
    });
    const esc = (options = {}) => {
        const event = { key: "Escape", preventDefault() { this.defaultPrevented = true; }, ...options };
        handlers.forEach(fn => fn(event));
        return !!event.defaultPrevented;
    };

    view.get('Object.assign(state, {conn:"up", thinking:true, cancellable:true})');
    overlay = true;
    assert.equal(esc(), false);
    assert.equal(overlay, false);
    appEl.dataset.sidebar = "open";
    assert.equal(esc(), false);
    appEl.dataset.sidebar = "closed";
    assert.equal(esc({ repeat: true }), false);
    assert.equal(esc({ isComposing: true }), false);
    assert.equal(esc(), true);
    view.get('state.prompt = {}');
    assert.equal(esc(), false);
    assert.deepEqual(messages, ["cancel_turn"]);
});
