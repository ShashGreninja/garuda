// tier: unit
const test = require("node:test");
const assert = require("node:assert/strict");
const { load, find, makeDocument } = require("./dom.js");

test("payment defaults show saved values and submit fixed actions", async () => {
    const actions = [];
    const c = load(["common.js", "setup.js"], {
        read: async () => ({ ok: true, data: { settings: { tor: true, batch_mode: "B.2", recurring_method: "7702" } } }),
        doAction: (action, args) => actions.push([action, JSON.parse(JSON.stringify(args))]),
    });
    const container = c.document.createElement("div");
    container.isConnected = true;
    await c.get("renderPaymentDefaults")(container);
    const selects = container.all().filter(e => e.tagName === "SELECT");
    assert.deepEqual(selects.map(e => e.value), ["B.2", "7702"]);
    for (const [index, label, value] of [
        [0, "batching mode", "ask"], [1, "recurring method", "batch_payer"],
    ]) {
        const button = find(container, "button", "Review " + label);
        assert.equal(button.disabled, true);
        selects[index].value = value;
        selects[index].onchange();
        assert.equal(button.disabled, false);
        button.onclick();
    }
    assert.deepEqual(actions, [
        ["batch_mode", { mode: "ask" }], ["recurring_method", { method: "batch_payer" }],
    ]);
});

function menuContext(globals = {}) {
    const document = makeDocument();
    document.getElementById("menuNav").hidden = true;
    return load(["common.js", "menu.js", "setup.js"], {
        document,
        panelProtocol: 3,
        extensionPrefs: {}, state: {}, link: null,
        $: (id) => document.getElementById(id),
        icon: () => document.createElement("span"),
        walletNames: () => [],
        currentWallet: () => "",
        chatBusy: () => false,
        ...globals,
    });
}

test("settings show model preferences, document filtering and onboarding", async () => {
    const saved = [];
    const c = menuContext({
        extensionPrefs: { safety: "medium" },
        chrome: { storage: { local: { set: async ({ extension_prefs }) => saved.push({ ...extension_prefs }) } } },
    });
    const tabs = c.document.getElementById("tabs");
    const body = c.document.getElementById("menuBody");
    const gear = c.document.getElementById("settingsBtn");
    assert.deepEqual(tabs.children.map(tab => tab.textContent), ["Payments", "Wallet", "Analytics", "Privacy", "Settings"]);
    c.get("openOverlay")("Settings", gear);
    assert.equal(gear.getAttribute("aria-expanded"), "true");
    assert.equal(find(tabs, "button", "Settings").getAttribute("aria-selected"), "true");
    assert.equal(body.firstChild.className, "setup-models");
    assert.ok(find(body, "div", "Local fallback"));
    assert.ok(find(body, "summary", "Onboarding"));
    assert.ok(find(body, "button", "Run setup again"));
    assert.equal(find(body, "summary", "Wallet and network"), undefined);
    const filtering = body.all().find(e => e.tagName === "LABEL" && e.textContent.startsWith("Document filtering"));
    const select = filtering.children[0];
    assert.deepEqual(select.children.map(e => [e.value, e.textContent]), [
        ["easy", "Regular"], ["medium", "Enhanced"], ["hard", "Maximum"],
    ]);
    assert.equal(select.value, "medium");
    select.value = "hard";
    await select.onchange();
    assert.deepEqual(saved, [{ safety: "hard" }]);
});

test("the privacy slider exposes zkAPI controls only in applied Maximum mode", () => {
    const requests = [];
    const state = { ready: { tor: true }, privacy: { chain: true, model: false } };
    const c = menuContext({ state, link: { postMessage: message => requests.push(message) } });
    const tabs = c.document.getElementById("tabs");
    const body = c.document.getElementById("menuBody");
    c.get("openOverlay")("Privacy");
    const privacy = find(tabs, "button", "Privacy");
    tabs.onkeydown({ target: privacy, key: "Home", preventDefault() {} });
    assert.equal(tabs.children[0].tabIndex, 0);
    const slider = body.all().find(e => e.type === "range");
    assert.equal(slider.getAttribute("aria-valuetext"), "Regular");
    find(body, "button", "Apply Regular").onclick();
    assert.equal(requests.at(-1).mode, "regular");
    slider.value = "1";
    slider.onchange();
    assert.equal(requests.at(-1).mode, "enhanced");
    state.privacy = { mode: "enhanced", chain: true, model: true };
    c.get("refreshPrivacyPanel")();
    assert.ok(body.textContent.includes("Tor is used"));
    assert.equal(find(body, "summary", "zkAPI funding"), undefined);
    state.privacy.mode = "maximum";
    c.get("refreshPrivacyPanel")();
    assert.ok(find(body, "summary", "zkAPI funding"));
    assert.ok(find(body, "option", "Resume reserved withdrawal"));
    assert.ok(find(body, "button", "Open recovery menu in terminal"));
    assert.equal(find(body, "summary", "zkAPI funding").parentNode.open, undefined);
});

test("a connected older engine gets a companion update message in Privacy", () => {
    const c = menuContext({ state: { ready: { network: "sepolia" } } });
    c.get("openOverlay")("Privacy");
    const body = c.document.getElementById("menuBody");
    assert.equal(body.all().find(e => e.type === "range").disabled, true);
    assert.match(body.textContent, /Wallet connected\. Update the wallet companion/);
    assert.equal(find(body, "button", "Apply Regular").hidden, true);
});

test("payments discard late reads on switch and wallet shortcut uses the existing read", async () => {
    const requests = [];
    const c = menuContext({
        link: { postMessage: message => requests.push(message) },
        statusCard: (data, title) => ({ wrap: c.get("el")("div", "", title) }),
    });
    const body = c.document.getElementById("menuBody");
    const reply = (request, response) => {
        c.get("onReadId")({ tag: request.id, re: request.id + "reply" });
        c.get("onReadDone")({ re: request.id + "reply", m: response });
    };
    c.get("openOverlay")("Payments");
    assert.deepEqual(JSON.parse(JSON.stringify(requests[0].sections)), ["wallets", "mandates", "deposits"]);
    const requestsTab = find(body, "button", "Requests");
    const pending = requestsTab.onclick();
    assert.deepEqual(JSON.parse(JSON.stringify(requests[1].sections)), ["requests"]);
    reply(requests[1], { ok: true, data: {} });
    await pending;
    reply(requests[0], { ok: true, data: {} });
    await Promise.resolve();
    const defaults = find(body, "button", "Payment defaults");
    assert.ok(defaults);
    assert.equal(defaults.id, "paymentContent-payment-defaults");
    assert.equal(body.children[1].textContent, "Requests");
    const pendingDefaults = defaults.onclick();
    assert.deepEqual(JSON.parse(JSON.stringify(requests[2].sections)), ["settings"]);
    const defaultsBody = body.children[1].firstChild;
    defaultsBody.isConnected = true;
    reply(requests[2], { ok: true, data: { settings: { batch_mode: "ask", recurring_method: "7702" } } });
    await pendingDefaults;
    assert.ok(find(body, "button", "Review batching mode"));
    const wallet = c.document.getElementById("walletBtn");
    c.get("openOverlay")("Wallet", wallet);
    assert.equal(wallet.getAttribute("aria-expanded"), "true");
    assert.deepEqual(JSON.parse(JSON.stringify(requests[3].sections)), ["wallets", "settings"]);
    c.get("closeOverlay")();
    reply(requests[3], { ok: true, data: {} });
    await Promise.resolve();
    assert.equal(body.textContent, "");
});

test("onboarding resumes on the review step and preserves an existing composer draft", async () => {
    const filled = [];
    const c = menuContext({
        state: { conn: "up", ready: { network: "anvil" } },
        walletNames: () => ["demo"],
        currentWallet: () => "demo",
        fill: value => filled.push(value),
        chrome: { storage: { local: { set: async () => {} } } },
    });
    c.get('extensionPrefs.setup = 2; showSetup()');
    assert.ok(find(c.document.body, "h2", "Models and privacy"));
    find(c.document.body, "button", "Configure models").onclick();
    assert.equal(c.get("setupBox.hidden"), true);
    c.get("closeOverlay")();
    assert.equal(c.get("setupBox.hidden"), false);
    c.document.getElementById("ask").value = "My draft";
    await find(c.document.body, "button", "Start chatting").onclick();
    assert.deepEqual(filled, []);
    assert.equal(c.get("extensionPrefs.setup"), "done");
    c.get('extensionPrefs.setup = "review"; showSetup()');
    c.document.getElementById("ask").value = "";
    await find(c.document.body, "button", "Start chatting").onclick();
    assert.deepEqual(filled, ["Show my balance"]);
});

test("Analytics keeps history separate from inspection and export", async () => {
    const c = menuContext();
    await c.get("openOverlay")("Analytics");
    const body = c.document.getElementById("menuBody");
    assert.ok(body.textContent.includes("Not connected"));
    assert.ok(find(body, "summary", "Inspect activity"));
    assert.ok(find(body, "summary", "Export history"));
});

test("the header cycles theme modes and System follows appearance without saving again", () => {
    const saved = [];
    const system = { matches: false };
    const c = menuContext({
        themeMedia: system,
        chrome: { storage: { local: { set: async ({ extension_prefs }) => saved.push({ ...extension_prefs }) } } },
    });
    const render = c.get('extensionPrefs = { theme: "auto", setup: "done" }; renderTheme');
    const cycle = c.get("cycleTheme");
    const $ = c.get("$");
    const check = (theme, icon, badge, label) => {
        assert.equal(c.document.documentElement.dataset.theme, theme);
        assert.equal($("themeIcon").getAttribute("href"), icon);
        assert.equal($("themeAuto").hidden, !badge);
        assert.equal($("themeBtn").getAttribute("aria-label"), label);
        assert.equal($("themeBtn").dataset.tip, label);
    };

    render();
    check(undefined, "#sun", true, "Theme: System. Switch to Dark.");
    cycle();
    check("dark", "#moon", false, "Theme: Dark. Switch to Light.");
    system.matches = true;
    render();
    check("dark", "#moon", false, "Theme: Dark. Switch to Light.");
    cycle();
    check("light", "#sun", false, "Theme: Light. Switch to System.");
    cycle();
    check(undefined, "#moon", true, "Theme: System. Switch to Dark.");
    system.matches = false;
    render();
    check(undefined, "#sun", true, "Theme: System. Switch to Dark.");
    assert.deepEqual(saved, ["dark", "light", "auto"].map(theme => ({ theme, setup: "done" })));
});
