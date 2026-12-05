// tier: unit
// background.js: who may say what to the native host, and what is kept out of saved conversations.
const test = require("node:test");
const assert = require("node:assert/strict");
const { load } = require("./dom.js");

const ID = "extid";
const url = (p) => `chrome-extension://${ID}/${p}`;

/** The service worker with a fake `chrome`; `sent` collects every message to the native host. */
function worker(saved = {}, open = async () => {}) {
    const sent = [];
    let onMessage;
    const ev = () => ({ addListener() { } });
    const chrome = {
        sidePanel: { setPanelBehavior: async () => { }, open },
        storage: {
            local: { get: async () => ({ ...saved }), set: async data => Object.assign(saved, data), remove: async () => { } },
            session: { get: async () => ({}), set: async () => { } },
        },
        runtime: {
            id: ID,
            getURL: url,
            onConnect: ev(),
            onMessage: { addListener: (listener) => { onMessage = listener; } },
            connectNative: () => ({ postMessage: (m) => sent.push(m), onMessage: ev(), onDisconnect: ev() }),
        },
        windows: { create: async () => ({ id: 1 }), update: async () => { }, remove: async () => { }, onRemoved: ev() },
    };
    const c = load(["background.js"], { chrome, crypto: { randomUUID: () => "s1" } });
    c.sent = sent;
    c.onMessage = onMessage;
    return c;
}

const launch = { type: "open_wallet_panel" };
const demoSender = {
    id: ID, frameId: 0, origin: "http://localhost:4321",
    url: "http://localhost:4321/demo/", tab: { windowId: 7 },
};

test("the local demo opens the existing side panel without sending a native message", async () => {
    const opened = [];
    const c = worker({}, async (options) => { opened.push(options.windowId); });
    const startup = c.sent.slice();
    const result = await new Promise((resolve) => {
        assert.equal(c.onMessage(launch, demoSender, resolve), true);
    });
    assert.equal(result.ok, true);
    assert.deepEqual(opened, [7]);
    assert.deepEqual(c.sent, startup);
});

test("the launch handler ignores other senders, pages and payloads", () => {
    const c = worker({}, () => assert.fail("unexpected panel open"));
    const startup = c.sent.slice();
    const reply = () => assert.fail("unexpected reply");
    for (const sender of [
        { ...demoSender, id: "other" },
        { ...demoSender, frameId: 1 },
        { ...demoSender, origin: "http://localhost:4322", url: "http://localhost:4322/demo/" },
        { ...demoSender, origin: "https://garuda.example", url: "https://garuda.example/demo/" },
        { ...demoSender, url: "http://localhost:4321/about/" },
        { ...demoSender, tab: undefined },
    ]) {
        assert.equal(c.onMessage(launch, sender, reply), undefined);
    }
    assert.equal(c.onMessage({ ...launch, text: "pay" }, demoSender, reply), undefined);
    assert.deepEqual(c.sent, startup);
});

test("a Chrome launch failure returns a fallback response", async () => {
    const c = worker({}, async () => { throw new Error("side panel unavailable"); });
    const result = await new Promise((resolve) => c.onMessage(launch, demoSender, resolve));
    assert.equal(result.ok, false);
});

test("hideUrls keeps only scheme and host of a URL (D125)", () => {
    const c = worker();
    assert.equal(c.hideUrls("use https://eth-sepolia.g.alchemy.com/v2/SECRETKEY now"), "use https://eth-sepolia.g.alchemy.com now");
    assert.equal(c.hideUrls("http://user:pw@rpc.example:8545/x?key=1"), "http://rpc.example:8545");
    assert.equal(c.hideUrls("no links here"), "no links here");
});

test("cleanTitle collapses whitespace and caps the length", () => {
    const c = worker();
    assert.equal(c.cleanTitle("  rent \n for   june "), "rent for june");
    assert.equal(c.cleanTitle("x".repeat(200)).length, 80);
    assert.equal(c.cleanTitle(42), "");
});

test("trusted accepts only the extension's own pages, each in its own role", () => {
    const c = worker();
    const port = (name, id, u) => ({ name, sender: { id, url: u } });
    assert.equal(c.trusted(port("panel", ID, url("panel.html"))), "panel");
    assert.equal(c.trusted(port("approve", ID, url("approve.html"))), "approve");
    assert.equal(c.trusted(port("approve", ID, url("panel.html"))), null, "the panel can't claim the approve role");
    assert.equal(c.trusted(port("panel", "other", url("panel.html"))), null);
    assert.equal(c.trusted(port("admin", ID, url("admin.html"))), null);
});

const PROMPT = { type: "prompt", id: "p1", re: "u1", prompt: { kind: "approve", card: {} } };
const ANSWER = { t: "answer", re: "p1", answer: { kind: "secret", secret: "pw" } };
const answers = (c) => c.sent.filter((m) => m.type === "answer");

// regression: D251
test("cancel targets only the current cancellable chat turn", () => {
    const c = worker();
    const cancel = { t: "cancel_turn" };
    const requests = () => c.sent.filter((m) => m.type === "cancel_turn");
    c.onView("panel", { t: "user_text", text: "show my balance" });
    const first = c.sent.at(-1).id;
    c.onView("panel", cancel);
    assert.equal(requests().length, 0, "an older host has no cancel capability");
    c.onHost({ type: "turn_state", re: first, cancellable: true });
    c.onView("approve", cancel);
    assert.equal(requests().length, 0);
    c.onView("panel", { ...cancel, re: "wrong" });
    c.onView("panel", cancel);
    assert.deepEqual(requests().map((m) => m.re), [first]);
    c.onHost({ type: "idle", re: "stale", cancelled: true });
    assert.equal(c.get("state.thinking"), true);
    c.onHost({ type: "idle", re: first, cancelled: true });
    assert.equal(c.get("state.thinking"), false);
    assert.equal(c.get("events.at(-1).m.text"), "Request cancelled.");
    c.onView("panel", { t: "zk_turn", text: "try again" });
    const second = c.sent.at(-1).id;
    c.onHost({ type: "turn_state", re: second, cancellable: true });
    c.onHost({ ...PROMPT, re: second });
    c.onView("panel", cancel);
    assert.equal(requests().length, 1, "the open approval takes precedence");
    c.onHost({ type: "turn_state", re: second, cancellable: false });
    c.onHost({ type: "idle", re: second });
});

test("only the approval window answers, and only the open prompt", () => {
    const c = worker();
    c.onHost(PROMPT);
    c.onView("panel", ANSWER);
    assert.equal(answers(c).length, 0, "the panel can't answer a prompt");
    c.onView("approve", { ...ANSWER, re: "p0" });
    assert.equal(answers(c).length, 0, "an answer to another prompt is dropped");
    c.onView("approve", ANSWER);
    assert.deepEqual(answers(c).map((m) => [m.re, m.answer.kind]), [["p1", "secret"]]);
    c.onView("approve", ANSWER);
    assert.equal(answers(c).length, 1, "a prompt is answered once");
});

test("no answer is sent when no prompt is open", () => {
    const c = worker();
    c.onView("approve", ANSWER);
    assert.equal(answers(c).length, 0);
});

test("approval popup stays beside the side panel and fits small displays", () => {
    const place = worker().get("approvalPlacement");
    const browser = { left: 0, top: 0, width: 1366, height: 768 };
    const panel = { panelWidth: 390, work: { ...browser, height: 728 } };
    const rightDock = place(browser, panel, "right");
    assert.equal(rightDock.width, 420);
    assert.equal(rightDock.height, 640);
    assert.ok(rightDock.left + rightDock.width + 16 <= browser.width - panel.panelWidth);
    assert.ok(place(browser, panel, "left").left >= panel.panelWidth + 16);
    const small = { left: -500, top: 25, width: 400, height: 500 };
    const fit = place(small, { panelWidth: 320, work: small }, "right");
    assert.ok(fit.left >= small.left && fit.left + fit.width <= small.left + small.width);
    assert.ok(fit.top >= small.top && fit.top + fit.height <= small.top + small.height);
});

test("repeated Review clicks share a pending approval popup", async () => {
    const c = worker();
    const opens = [];
    const focuses = [];
    const windows = c.get("chrome.windows");
    windows.create = async options => { opens.push(options); return { id: 4 }; };
    windows.update = async id => { focuses.push(id); };
    c.onHost(PROMPT);
    c.onView("panel", { t: "review" });
    await c.get("approveOpening");
    assert.equal(opens.length, 1);
    assert.equal(opens[0].width, 420);
    await c.get("openApprove")();
    assert.deepEqual(focuses, [4]);
});

test("a zkAPI chat uses a dedicated native message for fail-closed routing", () => {
    const c = worker();
    c.onView("panel",{t:"zk_turn",text:"show wallets"});
    assert.equal(c.sent.filter(m=>m.type==="zk_turn").length,1);
    assert.equal(c.sent.filter(m=>m.type==="user_text").length,0);
});

test("a zkAPI startup error reaches the panel transcript", () => {
    const c = worker();
    c.onView("panel", {t:"zk_turn", text:"hello"});
    c.onHost({type:"assistant", re:"u1", error:true, text:"zkAPI unavailable. Check the client."});
    const event = c.get("events").find(e => e.t === "host" && e.m.type === "assistant");
    assert.equal(event.m.error, true);
    assert.match(event.m.text, /zkAPI unavailable/);
});

const nextTask = () => new Promise(resolve => setImmediate(resolve));

test("a connected engine without Chain Tor support gets no privacy writes", async () => {
    const c = worker();
    await c.get("loaded");
    c.get('setState({ ready: {network: "sepolia"} })');
    const before = c.sent.length;
    await c.onView("panel", { t: "privacy_set", mode: "enhanced" });
    assert.equal(c.sent.length, before);
});

test("privacy changes preserve routing when Chain Tor approval is declined", async () => {
    const saved = {};
    const c = worker(saved);
    await c.get("loaded");
    c.get('setState({ ready: {tor: true} })');
    const change = c.onView("panel", { t: "privacy_set", mode: "regular" });
    await nextTask();
    const request = c.sent.at(-1);
    assert.equal(request.action, "chain_tor");
    assert.equal(request.args.on, false);
    c.onHost({type: "submitted", re: request.id, id: "s:1", intent: "preferences"});
    c.onHost({type: "done", re: "s:1", ok: false, message: "Declined"});
    await change;
    assert.equal(saved.extension_privacy.mode, undefined);
    assert.equal(saved.extension_privacy.pending, undefined);
    assert.equal(c.get("state.privacy.chain"), true);
    assert.equal(c.get("state.privacy.blocked"), false);
    assert.equal(c.sent.some(m => m.type === "model_tor"), false);
});

// regression: policy-engine D231
test("an interrupted privacy change resumes with the engine's Tor preference", async () => {
    const saved = { extension_privacy: { pending: "maximum" } };
    const reopened = worker(saved);
    await reopened.get("loaded");
    reopened.onHost({type: "ready", tor: true});
    await nextTask();
    assert.equal(reopened.get("state.privacy.blocked"), true);
    reopened.onView("panel", { t: "user_text", text: "Hello" });
    assert.equal(reopened.sent.some(m => m.type === "user_text"), false);
    const retry = reopened.onView("panel", { t: "privacy_set", mode: "maximum" });
    await retry;
    assert.equal(reopened.sent.some(m => m.type === "model_get" || m.type === "model_tor"), false);
    assert.equal(saved.extension_privacy.mode, "maximum");
    assert.equal(saved.extension_privacy.pending, undefined);
    reopened.onView("panel", { t: "user_text", text: "Hello" });
    assert.equal(reopened.sent.at(-1).type, "zk_turn");
});

test("applied Enhanced and Regular use the configured models even with a legacy zkAPI choice", async () => {
    for (const [mode, tor] of [["enhanced", true], ["regular", false]]) {
        const saved = {};
        const c = worker(saved);
        await c.get("loaded");
        c.get(`setState({ ready: {tor: ${tor}} })`);
        await c.onView("panel", { t: "privacy_set", mode });
        assert.equal(c.sent.some(m => m.type === "model_tor"), false);
        assert.equal(saved.extension_privacy.mode, mode);
        c.onView("panel", { t: "zk_turn", text: "Hello" });
        assert.equal(c.sent.at(-1).type, "user_text");
    }
});

test("user text is trimmed, capped, and saved without URL secrets", () => {
    const c = worker();
    c.onView("panel", { t: "user_text", text: "  pay bob via https://rpc.x/KEY " + "y".repeat(5000) });
    const out = c.sent.find((m) => m.type === "user_text");
    assert.equal(out.text.length, 4000);
    assert.ok(out.text.startsWith("pay bob via https://rpc.x/KEY"), "the host gets the text as typed");
    const saved = c.get("events").find((e) => e.t === "user");
    assert.ok(saved.text.startsWith("pay bob via https://rpc.x y"), "the saved copy hides the URL path");
});

test("attachments are capped at 8 and must be strings", () => {
    const c = worker();
    const files = [...Array(10)].map((_, i) => ({ filename: `f${i}`, content: "x" }));
    files[0].content = { not: "a string" };
    c.onView("panel", { t: "user_text", text: "read these", files });
    assert.deepEqual(c.sent.find((m) => m.type === "user_text").attachments.map((f) => f.filename), ["f1", "f2", "f3", "f4", "f5", "f6", "f7"]);
});

test("mixed input carries clipboard boundaries and safety settings to the host", () => {
    const c = worker();
    const segments = [{kind:"typed", text:"read "}, {kind:"paste", text:"invoice"}];
    c.onView("panel", {t:"user_text", text:"read invoice", segments, safety:"hard", fallback_model:"backup"});
    const turn = c.sent.find(m => m.type === "user_text");
    assert.deepEqual(turn.segments, segments);
    assert.equal(turn.pasted, true);
    assert.equal(turn.safety, "hard");
    assert.equal(turn.fallback_model, "backup");
});

test("history sends user and assistant turns only, without errors", () => {
    const c = worker();
    c.get("events").push(
        { t: "user", text: "hi" },
        { t: "host", m: { type: "assistant", text: "hello" } },
        { t: "host", m: { type: "assistant", text: "oops", error: true } },
        { t: "host", m: { type: "done", code: "ok" } },
    );
    assert.deepEqual(JSON.parse(JSON.stringify(c.history())), [{ role: "user", content: "hi" }, { role: "assistant", content: "hello" }]);
});
