// tier: unit
const test = require("node:test");
const assert = require("node:assert/strict");
const { load, find, makeDocument } = require("./dom.js");

test("chain Tor and payment defaults render separately and submit fixed actions", async () => {
    const actions = [];
    const c = load(["common.js", "setup.js"], {
        read: async () => ({ ok: true, data: { settings: { tor: true, batch_mode: "B.2", recurring_method: "7702" } } }),
        doAction: (action, args) => actions.push([action, JSON.parse(JSON.stringify(args))]),
    });
    const container = c.document.createElement("div");
    container.isConnected = true;
    const render = c.get("renderEnginePreferences");
    await render(container, "tor");
    const chain = container.all().filter(e => e.tagName === "SELECT");
    assert.deepEqual(chain.map(e => e.value), ["true"]);
    assert.equal(find(container, "button", "Review chain tor").disabled, true);
    chain[0].value = "false";
    chain[0].onchange();
    find(container, "button", "Review chain tor").onclick();
    await render(container, "payments");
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
        ["chain_tor", { on: false }], ["batch_mode", { mode: "ask" }], ["recurring_method", { method: "batch_payer" }],
    ]);
});

test("model Tor uses host settings and restores the saved value on failure", async () => {
    const requests = [];
    let response;
    const c = load(["common.js", "setup.js"], {
        panelProtocol: 1,
        link: { postMessage: msg => {
            requests.push(msg);
            c.get("onModelSettings")({ tag: msg.id, ...response });
        } },
    });
    response = { ok: true, settings: { tor: false, planner: { provider: "ollama", model: "example" } } };
    const container = c.document.createElement("div");
    container.isConnected = true;
    await c.get("renderModelTor")(container);
    const select = container.all().find(e => e.tagName === "SELECT");
    assert.equal(select.value, "false");
    response = { ok: false, message: "Wallet disconnected." };
    select.value = "true";
    await select.onchange();
    assert.equal(requests.at(-1).t, "model_tor");
    assert.equal(requests.at(-1).on, true);
    assert.equal(select.value, "false");
    assert.ok(container.textContent.includes("Wallet disconnected."));
    response = { ok: true, settings: { tor: true } };
    select.value = "true";
    await select.onchange();
    assert.equal(select.value, "true");
});

function menuContext(globals = {}) {
    const document = makeDocument();
    document.getElementById("menuNav").hidden = true;
    return load(["common.js", "menu.js", "setup.js"], {
        document,
        panelProtocol: 1,
        extensionPrefs: {}, state: {}, link: null,
        $: (id) => document.getElementById(id),
        icon: () => document.createElement("span"),
        walletNames: () => [],
        currentWallet: () => "",
        ...globals,
    });
}

test("gear opens Settings and Privacy groups Tor and zkAPI controls", () => {
    const c = menuContext();
    const tabs = c.document.getElementById("tabs");
    const body = c.document.getElementById("menuBody");
    const gear = c.document.getElementById("settingsBtn");
    assert.deepEqual(tabs.children.map(tab => tab.textContent), ["Payments", "Wallet", "Analytics", "Privacy", "Settings"]);
    c.get("openOverlay")("Settings", gear);
    assert.equal(gear.getAttribute("aria-expanded"), "true");
    assert.equal(find(tabs, "button", "Settings").getAttribute("aria-selected"), "true");
    assert.equal(body.firstChild.className, "setup-models");
    assert.ok(find(body, "summary", "Local fallback"));
    assert.equal(find(body, "div", "Appearance"), undefined);
    const privacy = find(tabs, "button", "Privacy");
    tabs.onkeydown({ target: privacy, key: "Home", preventDefault() {} });
    assert.equal(tabs.children[0].tabIndex, 0);
    privacy.onclick();
    assert.ok(body.textContent.includes("Inference route"));
    assert.ok(body.textContent.includes("Loading Model Tor"));
    assert.ok(find(body, "summary", "zkAPI funding"));
    assert.ok(find(body, "option", "Resume reserved withdrawal"));
    assert.ok(find(body, "button", "Open recovery menu in terminal"));
    assert.equal(find(body, "summary", "zkAPI funding").parentNode.open, undefined);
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
    assert.equal(body.children[1].textContent, "Requests");
    const wallet = c.document.getElementById("walletBtn");
    c.get("openOverlay")("Wallet", wallet);
    assert.equal(wallet.getAttribute("aria-expanded"), "true");
    assert.deepEqual(JSON.parse(JSON.stringify(requests[2].sections)), ["wallets", "settings"]);
    c.get("closeOverlay")();
    reply(requests[2], { ok: true, data: {} });
    await Promise.resolve();
    assert.equal(body.textContent, "");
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
