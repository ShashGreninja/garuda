// tier: unit
// approve.js: the approval card is drawn from the engine's resolved card, and the password goes out only on approve.
const test = require("node:test");
const assert = require("node:assert/strict");
const { load, find, makeDocument } = require("./dom.js");

const ADDR = "0x2222222222222222222222222222222222222222";
const CARD = {
    network: "sepolia", chain_id: 11155111, total_eth: "0.5", payer_name: "main", balance_eth: "3", max_fee_eth: "0.001",
    tags: ["rent"],
    payments: [{ payee_name: "bob", payee_address: ADDR, amount_eth: "0.5", saved: false, over_cap: true, tag: "rent", week_total_eth: "0.5", suggested_tag: "food" }],
};

test("pipeline choices send the selected record index", () => {
    const c = approval({ kind: "pipeline_choice", question: "Which record?", options: ["Alice", "Bob"] });
    find(c.main, "button", "Bob").onclick();
    assert.deepEqual(JSON.parse(JSON.stringify(c.posted)), [{ t: "answer", re: "p1", answer: { kind: "choice", index: 1 } }]);
});

test("pipeline choice can be cancelled", () => {
    const c = approval({ kind: "pipeline_choice", question: "Which record?", options: ["Alice"] });
    find(c.main, "button", "Cancel").onclick();
    assert.equal(c.posted[0].answer.kind, "cancel");
});

/** The approval window with one open prompt; `posted` collects what it sends to the service worker. */
function approval(prompt, document = makeDocument(), origin = undefined) {
    const posted = [];
    let onMsg;
    const chrome = { runtime: { connect: () => ({ postMessage: (m) => posted.push(m), onMessage: { addListener: (f) => { onMsg = f; } }, onDisconnect: { addListener() { } } }) } };
    const c = load(["common.js", "approve.js"], { chrome, document });
    onMsg({ k: "state", state: { prompt: { id: "p1", at: Date.now(), prompt, origin } } });
    c.main = c.document.getElementById("main");
    c.posted = posted;
    return c;
}

test("confirmation opens with focus on No", () => {
    const focused = [];
    const document = makeDocument();
    const createElement = document.createElement;
    document.createElement = tag => {
        const element = createElement(tag);
        element.focus = () => focused.push(element.textContent);
        return element;
    };
    const c = approval({ kind: "confirm", lines: [{ text: "Chain Tor", needs_password: true }] }, document);
    assert.equal(focused.at(-1), "No");
    assert.ok(find(c.main, "button", "Yes"));
});

test("the card shows the resolved payee, amount and warnings", () => {
    const c = approval({ kind: "approve", card: CARD });
    const text = c.main.textContent;
    assert.match(text, /Everything here comes from your wallet, not from the assistant/);
    assert.ok(text.includes(ADDR));
    assert.match(text, /0\.5 ETH/);
    assert.match(text, /sepolia · chain 11155111/);
    assert.match(text, /NOT SAVED: this is a new address/);
    assert.match(text, /OVER CAP: allowed only with the policy password/);
    assert.match(text, /The assistant suggested: food/, "assistant text is labelled as such");
});

test("the engine's simulation is shown on its own, and only when there is one (D223)", () => {
    const lines = ["Simulated just now on sepolia (block 42); gas aside, only this moves:", "main (this wallet): −0.5 ETH", "bob: +0.5 ETH"];
    const shown = approval({ kind: "approve", card: { ...CARD, simulation: lines } }).main.textContent;
    assert.match(shown, /Simulated before signing/);
    for (const l of lines) assert.ok(shown.includes(l), l);
    assert.doesNotMatch(approval({ kind: "approve", card: CARD }).main.textContent, /Simulated before signing/);
});

test("a Ledger card asks for no password and approves with an empty one (D227)", () => {
    const c = approval({ kind: "approve", card: { ...CARD, signer: "ledger" } });
    assert.match(c.main.textContent, /confirm each transaction on your Ledger/);
    assert.ok(!c.main.all().some((e) => e.tagName === "INPUT" && e.type === "password"), "no password field");
    find(c.main, "button", "Approve, then sign on Ledger").onclick();
    assert.deepEqual(JSON.parse(JSON.stringify(c.posted)), [{ t: "answer", re: "p1", answer: { kind: "secret", secret: "" } }]);
});

test("approve without a password sends nothing", () => {
    const c = approval({ kind: "approve", card: CARD });
    find(c.main, "button", "Approve and sign").onclick();
    assert.deepEqual(c.posted, []);
    assert.match(c.main.textContent, /Type the keystore password/);
});

test("approve sends the password as the answer to the open prompt, then clears the field", () => {
    const c = approval({ kind: "approve", card: CARD });
    const pw = c.main.all().find((e) => e.tagName === "INPUT" && e.type === "password");
    pw.value = "hunter2";
    find(c.main, "button", "Approve and sign").onclick();
    assert.deepEqual(JSON.parse(JSON.stringify(c.posted)), [{ t: "answer", re: "p1", answer: { kind: "secret", secret: "hunter2" } }]);
    assert.equal(pw.value, "");
});

test("decline sends a cancel", () => {
    const c = approval({ kind: "approve", card: CARD });
    find(c.main, "button", "Decline").onclick();
    assert.equal(c.posted[0].answer.kind, "cancel");
});

test("an unknown prompt kind can only be declined", () => {
    const c = approval({ kind: "something_new" });
    assert.match(c.main.textContent, /can't show a "something_new" question/);
    assert.deepEqual(c.main.all().filter((e) => e.tagName === "BUTTON").map((b) => b.textContent), ["Decline"]);
});

test("a new policy password needs 4 characters and a matching repeat", () => {
    const c = approval({ kind: "new_password" });
    const [a, b] = c.main.all().filter((e) => e.tagName === "INPUT");
    const send = find(c.main, "button", "Send");
    a.value = b.value = "abc";
    send.onclick();
    assert.match(c.main.textContent, /at least 4 characters/);
    a.value = "abcd"; b.value = "abce";
    send.onclick();
    assert.match(c.main.textContent, /didn't match/);
    assert.deepEqual(c.posted, []);
    b.value = "abcd";
    send.onclick();
    assert.equal(c.posted[0].answer.secret, "abcd");
});

// regression: policy engine D201
test("a prompt an external agent asked for says so above the card", () => {
    const c = approval({ kind: "approve", card: CARD }, makeDocument(), "your agent claude-code (key 1a2b3c4d)");
    assert.match(c.main.textContent, /Requested by your agent claude-code \(key 1a2b3c4d\), not typed in this wallet/);
    const plain = approval({ kind: "approve", card: CARD });
    assert.doesNotMatch(plain.main.textContent, /Requested by/);
});
