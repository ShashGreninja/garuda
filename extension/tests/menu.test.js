// tier: unit
const test = require("node:test");
const assert = require("node:assert/strict");
const { load, find, makeDocument } = require("./dom.js");

test("chain and payment preferences show saved values and submit fixed actions", async () => {
    const actions = [];
    const c = load(["common.js", "setup.js"], {
        read: async () => ({ ok: true, data: { settings: { tor: true, batch_mode: "B.2", recurring_method: "7702" } } }),
        doAction: (action, args) => actions.push([action, JSON.parse(JSON.stringify(args))]),
    });
    const container = c.document.createElement("div");
    container.isConnected = true;
    await c.get("renderEnginePreferences")(container);
    const selects = container.all().filter(e => e.tagName === "SELECT");
    assert.deepEqual(selects.map(e => e.value), ["true", "B.2", "7702"]);
    for (const [index, label, value] of [
        [0, "chain tor", "false"], [1, "batching mode", "ask"], [2, "recurring method", "batch_payer"],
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
    await c.get("renderModels")(container);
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

test("zkAPI controls have their own tab", async () => {
    const document = makeDocument();
    let fundingOptions;
    const c = load(["common.js", "menu.js"], {
        document,
        extensionPrefs: {}, state: {}, link: null,
        $: (id) => document.getElementById(id),
        icon: () => document.createElement("span"),
        settingsControls: () => c.document.createElement("div"),
        setupSelect: (label, values, current) => {
            if (label === "Funding operation") fundingOptions = values;
            const wrap = c.document.createElement("label");
            wrap.textContent = label;
            const select = c.document.createElement("select");
            select.value = current;
            wrap.append(select);
            return {wrap, select};
        },
    });
    assert.ok(find(c.document.getElementById("tabs"), "button", "zkAPI"));
    await c.get("openPage")("zkAPI", null);
    assert.ok(c.document.getElementById("menuBody").textContent.includes("Funding operation"));
    assert.ok(fundingOptions.some(([value]) => value === "resume_withdrawal"));
    assert.ok(find(c.document.getElementById("menuBody"), "button", "Open recovery menu in terminal"));
});
