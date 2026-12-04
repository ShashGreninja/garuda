const test = require("node:test");
const assert = require("node:assert/strict");
const vm = require("node:vm");
const fs = require("node:fs");
const path = require("node:path");

function event() {
    const listeners = [];
    return { addListener(fn) { listeners.push(fn); }, emit(...args) { return listeners.map(fn => fn(...args)); } };
}

async function worker() {
    const messages = [];
    const native = { onMessage: event(), onDisconnect: event(), sent: [], postMessage(m) { this.sent.push(m); } };
    const runtime = { id: "wallet", onConnect: event(), connectNative: () => native,
        getURL: p => `chrome-extension://wallet/${p}` };
    const area = () => ({ get: async () => ({}), set: async () => {}, remove: async () => {} });
    const chrome = { runtime, storage: { local: area(), session: area() },
        sidePanel: { setPanelBehavior: async () => {} },
        windows: { onRemoved: event(), getAll: async () => [], create: async () => ({ id: 1 }),
            remove: async () => {}, update: async () => {} } };
    const context = vm.createContext({ chrome, console, crypto: { randomUUID: () => "new" },
        setTimeout: () => 1, clearTimeout: () => {} });
    vm.runInContext(fs.readFileSync(path.join(__dirname, "../background.js"), "utf8"), context);
    const panel = { name: "panel", sender: { id: "wallet", url: "chrome-extension://wallet/panel.html" },
        onMessage: event(), onDisconnect: event(), postMessage: m => messages.push(m) };
    await Promise.all(runtime.onConnect.emit(panel));
    return { native, panel, messages };
}

test("network switch reports progress and the confirmed result", async () => {
    const { native, panel, messages } = await worker();
    assert.equal(messages[0].protocol, 3);
    panel.onMessage.emit({ t: "setup_network", id: "setup1", network: "sepolia" });
    const action = native.sent.at(-1);
    assert.equal(action.action, "network_use");
    native.onMessage.emit({ type: "submitted", re: action.id, id: "s:1", intent: "network" });
    native.onMessage.emit({ type: "prompt", re: "s:1", id: "p1", prompt: { kind: "confirm" } });
    assert.ok(messages.some(m => m.k === "setup_progress" && m.tag === "setup1" && /Confirm/.test(m.message)));
    native.onMessage.emit({ type: "done", re: "s:1", ok: true });
    assert.ok(messages.some(m => m.k === "setup_action" && m.tag === "setup1" && m.ok));
});

test("older hosts and disconnects fail pending settings promptly", async () => {
    const { native, panel, messages } = await worker();
    panel.onMessage.emit({ t: "model_get", id: "model1" });
    native.onMessage.emit({ type: "notice", re: native.sent.at(-1).id, text: "unsupported" });
    assert.ok(messages.some(m => m.k === "model_settings" && m.tag === "model1" && !m.ok && /host/.test(m.message)));
    panel.onMessage.emit({ t: "model_get", id: "model2" });
    native.onDisconnect.emit();
    assert.ok(messages.some(m => m.k === "model_settings" && m.tag === "model2" && !m.ok && /closed/.test(m.message)));
});
