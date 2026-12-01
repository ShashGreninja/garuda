// tier: unit
// background.js: who may say what to the native host, and what is kept out of saved conversations.
const test = require("node:test");
const assert = require("node:assert/strict");
const { load } = require("./dom.js");

const ID = "extid";
const url = (p) => `chrome-extension://${ID}/${p}`;

/** The service worker with a fake `chrome`; `sent` collects every message to the native host. */
function worker() {
    const sent = [];
    const ev = () => ({ addListener() { } });
    const chrome = {
        sidePanel: { setPanelBehavior: async () => { } },
        storage: {
            local: { get: async () => ({}), set: async () => { }, remove: async () => { } },
            session: { set: async () => { } },
        },
        runtime: {
            id: ID,
            getURL: url,
            onConnect: ev(),
            connectNative: () => ({ postMessage: (m) => sent.push(m), onMessage: ev(), onDisconnect: ev() }),
        },
        windows: { create: async () => ({ id: 1 }), update: async () => { }, remove: async () => { }, onRemoved: ev() },
    };
    const c = load(["background.js"], { chrome, crypto: { randomUUID: () => "s1" } });
    c.sent = sent;
    return c;
}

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
