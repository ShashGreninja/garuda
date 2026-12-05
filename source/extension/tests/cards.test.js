// tier: unit
// common.js and cards.js: formatting and the cards drawn from the engine's own fields.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { load, EXT } = require("./dom.js");

const ADDR = "0x1111111111111111111111111111111111111111";
const HASH = "0x" + "ab".repeat(32);
const ui = () => load(["common.js", "cards.js"], { state: { ready: { network: "sepolia" } } });

test("no script writes HTML: every value is drawn as text", () => {
    // The approval card and the thread show engine and assistant text; none of it may be parsed as markup.
    const sinks = /\.innerHTML\b|\.outerHTML\b|insertAdjacentHTML|document\.write|\beval\(|new Function\(/;
    for (const f of fs.readdirSync(EXT).filter((f) => f.endsWith(".js"))) {
        assert.doesNotMatch(fs.readFileSync(path.join(EXT, f), "utf8"), sinks, f);
    }
    // The one parser is icons.js, on a sprite built from constants only.
    const parsers = fs.readdirSync(EXT).filter((f) => f.endsWith(".js") && /DOMParser/.test(fs.readFileSync(path.join(EXT, f), "utf8")));
    assert.deepEqual(parsers, ["icons.js"]);
});

test("markup in a value stays literal text", () => {
    const c = ui();
    const r = c.row("To", '<img src=x onerror="alert(1)">');
    assert.equal(r.textContent, 'To<img src=x onerror="alert(1)">');
    assert.equal(r.all().filter((e) => e.tagName === "IMG").length, 0);
});

test("orDash and short", () => {
    const c = ui();
    assert.equal(c.get("orDash(null)"), "-");
    assert.equal(c.get("orDash('')"), "-");
    assert.equal(c.get("orDash(0)"), "0");
    assert.equal(c.get("short")(ADDR), "0x1111…1111");
    assert.equal(c.get("short")("not an address"), "not an address");
});

test("codeWords never turns an unknown code into success", () => {
    const c = ui();
    assert.equal(c.codeWords({ code: "made_up" }), "The wallet refused this. Nothing was sent.");
    assert.equal(c.codeWords({ code: "declined" }), "You declined, so nothing was sent.");
    assert.equal(c.codeWords({ code: "unsupported", data: { intent: "rate" } }), "Exchange rate unavailable.");
    assert.equal(c.codeWords({ code: "unsupported", data: { intent: "swap" } }), '"swap" isn\'t built yet.');
});

test("statusChip sorts statuses into ok, bad and pending", () => {
    const c = ui();
    assert.equal(c.statusChip("confirmed").className, "chip-s ok");
    assert.equal(c.statusChip("not_sent").className, "chip-s bad");
    assert.equal(c.statusChip("not_sent").textContent, "not sent");
    assert.equal(c.statusChip("pending").className, "chip-s pending");
    assert.equal(c.statusChip("whatever").className, "chip-s info");
});

test("addressEl emphasises the ends of a real address only", () => {
    const c = ui();
    const a = c.addressEl(ADDR);
    assert.equal(a.textContent, ADDR);
    assert.deepEqual(a.children.map((e) => e.tagName), ["B", "SPAN", "B"]);
    assert.equal(c.addressEl("vitalik.eth").children.length, 0);
});

test("txRow links only a well-formed hash on a network with a pinned explorer", () => {
    const c = ui();
    const link = (r) => r.all().find((e) => e.tagName === "A");
    const a = link(c.txRow(HASH, "sepolia"));
    assert.equal(a.href, "https://sepolia.etherscan.io/tx/" + HASH);
    assert.equal(a.rel, "noopener noreferrer");
    assert.equal(link(c.txRow(HASH, "anvil")), undefined);
    assert.equal(link(c.txRow("javascript:alert(1)//" + "a".repeat(60), "sepolia")), undefined);
});

test("toEth is exact and drops trailing zeros", () => {
    const c = ui();
    assert.equal(c.toEth("1500000000", 9), "1.5");
    assert.equal(c.toEth(1, 18), "0.000000000000000001");
    assert.equal(c.toEth("123456789012345678901234567890", 18), "123456789012.34567890123456789");
    assert.equal(c.toEth("-2000000000", 9), "-2");
    assert.equal(c.toEth("0", 9), "0");
    assert.equal(c.toEth("1.5", 9), null);
    assert.equal(c.toEth("abc", 9), null);
});

test("nice turns field names into labels", () => {
    const c = ui();
    assert.equal(c.nice("access_mode"), "Access Mode");
    assert.equal(c.nice("rpc"), "RPC");
    assert.equal(c.nice("total_eth"), "Total ETH");
});

test("a payment result says Sent only when every payment was sent", () => {
    const c = ui();
    const head = (txs) => c.resultCard({ data: { txs } }).head.textContent;
    assert.match(head([{ status: "sent" }, { status: "confirmed" }]), /Sent$/);
    assert.match(head([{ status: "sent" }, { status: "failed" }]), /Partly sent$/);
    assert.match(head([{ status: "failed" }]), /Not sent$/);
});

test("errorCard is a refusal and shows the code", () => {
    const c = ui();
    const e = c.errorCard({ code: "policy_denied", message: "over the weekly cap" });
    assert.ok(e.card.classList.contains("refused"));
    assert.match(e.card.textContent, /Your policy doesn't allow this/);
    assert.match(e.card.textContent, /over the weekly cap/);
    assert.match(e.card.textContent, /policy_denied$/);
});

// regression: policy engine D241
test("refused local Anvil connections explain how to recover", () => {
    const c = ui();
    const local = "checking the RPC's chain id: HTTP request to http://127.0.0.1:8545/ failed: Connection refused";
    assert.match(c.errorCard({ code: "bad_rpc", message: local }).card.textContent, /local Anvil network is unavailable.*update or reinstall the wallet companion/);
    assert.doesNotMatch(c.codeWords({ code: "bad_rpc", message: local.replace("127.0.0.1", "rpc.example") }), /reinstall the wallet companion/);
});

// regression: policy engine D247
test("market reference is labeled in direct and sequence results", () => {
    const c = ui();
    const result = {
        ok: true,
        data: {
            base: "USDT", quote: "USDC", amount_in: "10", amount_out: "9.8",
            effective_rate: "0.98", source: "kraken", rate_kind: "market_reference",
            fetched_at: "2026-12-05T00:00:00Z",
        },
    };
    for (const card of [c.resultCard(result), c.resultCard({ ok: true, data: { steps: [result] } })]) {
        assert.match(card.card.textContent, /Market reference/);
        assert.match(card.card.textContent, /10 USDT ≈ 9\.8 USDC/);
        assert.match(card.card.textContent, /Kraken/);
    }
});

// regression: policy engine D184
test("refused rates show a highlighted warning and all pool quotes", () => {
    const c = ui();
    const refused = {
        ok: false, code: "refused", message: "The pools disagree by 20.48%, above the 5.00% limit.",
        data: {
            intent: "rate", base: "USDT", quote: "USDC", amount_in: "10",
            pool_quotes: [
                { fee_tier: 500, amount_out: "0.000698", effective_rate: "0.0000698" },
                { fee_tier: 3000, amount_out: "0.000555", effective_rate: "0.0000555" },
            ],
        },
    };
    const card = c.errorCard(refused);
    assert.ok(card.body.firstChild.classList.contains("bad"));
    assert.match(card.body.firstChild.textContent, /20\.48%/);
    assert.match(card.body.textContent, /0\.05% fee10 USDT ≈ 0\.000698 USDC/);
    assert.match(card.body.textContent, /0\.0000555 USDC per USDT/);
    const sequence = c.errorCard({ code: "refused", data: { steps: [refused] } });
    assert.match(sequence.body.textContent, /Indicative pool quotes/);
    assert.match(sequence.body.textContent, /0\.30% fee/);
});

test("insightCard shows wei and gwei columns in ETH", () => {
    const c = ui();
    const one = c.insightCard({ columns: ["total_gwei"], rows: [["2500000000"]] });
    assert.match(one.body.textContent, /Total \(ETH\)2\.5/);
    const none = c.insightCard({ columns: ["x"], rows: [] });
    assert.match(none.body.textContent, /No payments match/);
    const cut = c.insightCard({ columns: ["a", "b"], rows: [[1, 2], [3, 4]], truncated: true });
    assert.match(cut.card.textContent, /More rows than shown/);
});

test("meter clamps to 0..100 and warns past 85%", () => {
    const c = ui();
    assert.equal(c.meter("1", "5").firstChild.style.width, "100%");
    assert.ok(c.meter("1", "0.9").classList.contains("warn"));
    assert.equal(c.meter("0", "1").firstChild.style.width, "0%");
});

// regression: pipeline D123
test("a prompt that looks like it holds a secret is never kept in the history", () => {
    const keep = ui().get("keepInHistory");
    for (const ok of ["pay alice 0.01 eth", "send kabir 20 usdt for dinner", "rpc add https://rpc.sepolia.org",
        "speed up my stuck payment"]) {
        assert.equal(keep(ok), true, ok);
    }
    for (const secret of [
        "rpc add mynode https://eth-sepolia.g.alchemy.com/v2/AbCdEfGh12345678IjKl",
        "use https://user:pw@node.example/rpc", "my key is " + "ab".repeat(32),
        "api_key=sk-or-v1-0123456789abcdef", "token: hunter2", "openai sk-ABCDEFGHIJKLMNOPQRSTUV"]) {
        assert.equal(keep(secret), false, secret);
    }
});

// regression: policy engine D205
test("the caps card shows each wallet's own limit beside the payees' caps", () => {
    const c = ui();
    const card = c.get("statusCard")({ caps: {
        payees: [{ name: "alice", weekly_cap_eth: "0.5", weekly_left_eth: "0.4", week_total_eth: "0.1" }],
        wallets: [{ name: "savings", weekly_cap_eth: "1", weekly_left_eth: "0.7", week_total_eth: "0.3", tx_cap_eth: "0.2" }],
    } });
    const text = card.body.textContent;
    assert.match(text, /wallet savings/);
    assert.match(text, /0\.7 left of 1 ETH this week, to anyone/);
    assert.match(text, /alice/);
    // Wallet limits alone (no saved payees) still show.
    const only = c.get("statusCard")({ caps: { payees: [], wallets: [{ name: "daily", weekly_cap_eth: "2", weekly_left_eth: "2", week_total_eth: "0" }] } });
    assert.match(only.body.textContent, /wallet daily/);
});
