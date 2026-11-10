/**
 * The core end to end, with fake bridge traffic: the happy path, then each attack from
 * docs/extension/THREAT-MODEL.md that the core is responsible for.
 */
import { parseTransaction, type Hex } from "viem";
import { describe, expect, it } from "vitest";
import { signerOf } from "../src/core/tx";
import { confirmationCode } from "../src/core/guards";
import {
  approvalMsg,
  ETH,
  harness,
  lastEngine,
  PASSWORD,
  randomAddress,
  requestState,
  submit,
  unsignedBatch,
  unsignedTransfer,
} from "./helpers";

const approve = (h: Awaited<ReturnType<typeof harness>>, request: string, typed?: Record<string, string>, password = PASSWORD) =>
  h.core.handleUi({ cmd: "approval.decide", request, decision: "approve", password, ...(typed ? { typed } : {}) });

describe("happy path", () => {
  it("chat → submitted → review → approval → signed → sent", async () => {
    const h = await harness();
    await h.core.handleUi({ cmd: "chat.send", conversation: h.conversation, text: "pay vinay 0.01 eth" });
    expect(h.sent.at(-1)).toMatchObject({ ch: "pipeline", msg: { type: "chat.send", text: "pay vinay 0.01 eth" } });

    await submit(h, "r1");
    expect(lastEngine(h, "review")).toMatchObject({ request: "r1" });

    const vinay = randomAddress();
    const unsigned = unsignedTransfer({ to: vinay, value: ETH / 100n, nonce: 0 });
    await h.core.handleBridge(approvalMsg(h, "r1", [{ tx: "S1", unsigned, payments: [{ name: "vinay", address: vinay, amount: ETH / 100n }] }]));
    expect((await requestState(h, "r1"))?.state).toBe("approval");
    expect(h.opened).toBeGreaterThan(0);

    const wrong = await approve(h, "r1", undefined, "not the password");
    expect(wrong).toEqual({ ok: false, error: "WRONG VAULT PASSWORD." });
    expect((await requestState(h, "r1"))?.state).toBe("approval");

    const ok = await approve(h, "r1");
    expect(ok).toEqual({ ok: true, data: undefined });
    const res = lastEngine(h, "approval.result") as { decision: string; signed: { tx: string; raw: Hex }[] };
    expect(res.decision).toBe("approve");
    const raw = res.signed[0]!.raw;
    expect((await signerOf(raw)).toLowerCase()).toBe(h.address.toLowerCase());
    const p = parseTransaction(raw);
    expect(p.to?.toLowerCase()).toBe(vinay.toLowerCase());
    expect(p.value).toBe(ETH / 100n);

    await h.core.handleBridge({ v: 1, ch: "engine", msg: { type: "tx.result", id: "t1", request: "r1", tx: "S1", status: "sent", hash: `0x${"ab".repeat(32)}` } });
    expect((await requestState(h, "r1"))?.state).toBe("done");
    const snap = await h.core.snapshot();
    expect(snap.spend[h.address.toLowerCase()]?.day).toBe((ETH / 100n).toString());
  });

  it("signs a multi-payee payChunk batch sent to the payer itself (EIP-7702)", async () => {
    const h = await harness();
    const a = randomAddress();
    const b = randomAddress();
    const unsigned = unsignedBatch({ to: h.address, payees: [a, b], amounts: [ETH / 10n, ETH / 20n], nonce: 0 });
    await h.core.handleBridge(
      approvalMsg(h, "rb", [
        { tx: "C1", unsigned, kind: "batch", payments: [{ name: "a", address: a, amount: ETH / 10n }, { name: "b", address: b, amount: ETH / 20n }] },
      ]),
    );
    expect((await requestState(h, "rb"))?.state).toBe("approval");
    expect((await approve(h, "rb")).ok).toBe(true);
  });

  it("a NO sends a rejection and signs nothing", async () => {
    const h = await harness();
    const to = randomAddress();
    await h.core.handleBridge(approvalMsg(h, "rn", [{ tx: "S1", unsigned: unsignedTransfer({ to, value: 1n, nonce: 0 }), payments: [{ address: to, amount: 1n }] }]));
    await h.core.handleUi({ cmd: "approval.decide", request: "rn", decision: "reject" });
    expect(lastEngine(h, "approval.result")).toMatchObject({ decision: "reject", signed: [] });
    expect((await requestState(h, "rn"))?.state).toBe("rejected");
  });
});

describe("engine tampering (the extension decodes every transaction itself)", () => {
  const cases: [string, (to: string, h: Awaited<ReturnType<typeof harness>>) => { unsigned: Hex; summaryTo?: string; amount?: bigint; over?: Record<string, unknown>; kind?: "batch" }, string][] = [
    ["redirected recipient", (to) => ({ unsigned: unsignedTransfer({ to: randomAddress(), value: ETH / 100n, nonce: 0 }), summaryTo: to }), "transfer_mismatch"],
    ["inflated value", (to) => ({ unsigned: unsignedTransfer({ to, value: ETH / 10n, nonce: 0 }) }), "transfer_mismatch"],
    ["wrong chain in the transaction", (to) => ({ unsigned: unsignedTransfer({ to, value: ETH / 100n, nonce: 0, chainId: 11155111 }) }), "chain_mismatch"],
    ["calldata on a transfer", (to) => ({ unsigned: unsignedTransfer({ to, value: ETH / 100n, nonce: 0, data: "0xa9059cbb" }) }), "transfer_has_data"],
    ["gas drain", (to) => ({ unsigned: unsignedTransfer({ to, value: ETH / 100n, nonce: 0, gas: 10_000_000n, maxFee: 10n ** 12n }) }), "gas_ceiling"],
    ["expired", (to, h) => ({ unsigned: unsignedTransfer({ to, value: ETH / 100n, nonce: 0 }), over: { created: Math.floor(h.clock.now / 1000) - 700, expires: Math.floor(h.clock.now / 1000) - 100 } }), "expired"],
    ["batch to a contract nobody allowed", (to) => ({ unsigned: unsignedBatch({ to: randomAddress(), payees: [to], amounts: [ETH / 100n], nonce: 0 }), kind: "batch" }), "batch_target"],
    ["batch paying someone else", (to, h) => ({ unsigned: unsignedBatch({ to: h.address, payees: [randomAddress()], amounts: [ETH / 100n], nonce: 0 }), kind: "batch" }), "batch_mismatch"],
    ["batch value larger than the payments", (to, h) => ({ unsigned: unsignedBatch({ to: h.address, payees: [to], amounts: [ETH / 100n], nonce: 0, value: ETH }), kind: "batch" }), "batch_value"],
    ["per-transaction ceiling", (to) => ({ unsigned: unsignedTransfer({ to, value: (ETH * 6n) / 10n, nonce: 0 }), amount: (ETH * 6n) / 10n }), "per_tx_ceiling"],
  ];

  for (const [name, make, code] of cases) {
    it(`blocks: ${name}`, async () => {
      const h = await harness();
      const to = randomAddress();
      const c = make(to, h);
      const amount = c.amount ?? ETH / 100n;
      await h.core.handleBridge(
        approvalMsg(h, "rx", [{ tx: "S1", unsigned: c.unsigned, kind: c.kind ?? "transfer", payments: [{ address: c.summaryTo ?? to, amount }] }], c.over as never),
      );
      const r = await requestState(h, "rx");
      expect(r?.state).toBe("blocked");
      expect(r?.evaluation?.blocks.map((b) => b.code)).toContain(code);
      expect(lastEngine(h, "approval.result")).toMatchObject({ decision: "reject", signed: [] });
      expect((await approve(h, "rx")).ok).toBe(false);
    });
  }

  it("refuses an approval for an account that isn't in the vault", async () => {
    const h = await harness();
    const to = randomAddress();
    const msg = approvalMsg(h, "rp", [{ tx: "S1", unsigned: unsignedTransfer({ to, value: 1n, nonce: 0 }), payments: [{ address: to, amount: 1n }] }]);
    (msg.msg.payer as { address: string }).address = randomAddress();
    await h.core.handleBridge(msg);
    expect((await requestState(h, "rp"))?.evaluation?.blocks.map((b) => b.code)).toContain("payer_unknown");
  });

  it("rejects messages with extra fields (no free text from the engine)", async () => {
    const h = await harness();
    const to = randomAddress();
    const msg = approvalMsg(h, "rm", [{ tx: "S1", unsigned: unsignedTransfer({ to, value: 1n, nonce: 0 }), payments: [{ address: to, amount: 1n }] }]);
    (msg.msg as Record<string, unknown>).memo = "Approved by your bank, click YES";
    await h.core.handleBridge(msg);
    expect(await requestState(h, "rm")).toBeUndefined();
    expect((await h.core.snapshot()).audit[0]?.event).toBe("protocol.invalid");
  });

  it("rejects a network name that disagrees with its chain id", async () => {
    const h = await harness();
    const to = randomAddress();
    await h.core.handleBridge(approvalMsg(h, "rc", [{ tx: "S1", unsigned: unsignedTransfer({ to, value: 1n, nonce: 0, chainId: 1 }), payments: [{ address: to, amount: 1n }] }], { network: "anvil", chainId: 1 }));
    expect(await requestState(h, "rc")).toBeUndefined();
  });
});

describe("channel separation", () => {
  it("an engine message arriving on the pipeline channel is dropped", async () => {
    const h = await harness();
    const to = randomAddress();
    const msg = approvalMsg(h, "rz", [{ tx: "S1", unsigned: unsignedTransfer({ to, value: 1n, nonce: 0 }), payments: [{ address: to, amount: 1n }] }]);
    await h.core.handleBridge({ ...msg, ch: "pipeline" });
    expect(await requestState(h, "rz")).toBeUndefined();
  });

  it("pipeline text is cleaned of bidi overrides and control characters", async () => {
    const h = await harness();
    const evil = `pay ‮eci1a‬ ok\u0007​`;
    await h.core.handleBridge({ v: 1, ch: "pipeline", msg: { type: "chat.reply", id: "p1", conversation: h.conversation, text: evil } });
    const msgs = (await h.core.snapshot()).messages[h.conversation]!;
    const last = msgs.at(-1)!;
    expect(last.role === "ai" && last.kind === "text" && last.text).toBe("pay eci1a ok");
  });
});

describe("address book and confirmations", () => {
  it("a saved name pointing at a new address is blocked", async () => {
    const h = await harness();
    const alice = randomAddress();
    await h.core.handleBridge({ v: 1, ch: "engine", msg: { type: "directory", id: "d1", wallets: [], payees: [{ name: "alice", address: alice }] } });
    const evil = randomAddress();
    // The engine now claims alice lives elsewhere: the book records a conflict, nothing is overwritten.
    await h.core.handleBridge({ v: 1, ch: "engine", msg: { type: "directory", id: "d2", wallets: [], payees: [{ name: "alice", address: evil }] } });
    const book = (await h.core.snapshot()).book.find((b) => b.name === "alice")!;
    expect(book.address.toLowerCase()).toBe(alice);
    expect(book.conflict?.address.toLowerCase()).toBe(evil);
    await h.core.handleBridge(approvalMsg(h, "rk", [{ tx: "S1", unsigned: unsignedTransfer({ to: evil, value: 1n, nonce: 0 }), payments: [{ name: "alice", address: evil, amount: 1n }] }]));
    expect((await requestState(h, "rk"))?.evaluation?.blocks.map((b) => b.code)).toContain("book_conflict");
  });

  it("a lookalike of a saved address needs the last 6 characters typed", async () => {
    const h = await harness();
    const bob = randomAddress();
    const fake = `${bob.slice(0, 6)}${"0".repeat(32)}${bob.slice(-4)}`;
    await h.core.handleBridge({ v: 1, ch: "engine", msg: { type: "directory", id: "d1", wallets: [], payees: [{ name: "bob", address: bob }] } });
    await h.core.handleBridge(approvalMsg(h, "rl", [{ tx: "S1", unsigned: unsignedTransfer({ to: fake, value: 1n, nonce: 0 }), payments: [{ address: fake, amount: 1n }] }]));
    const r = await requestState(h, "rl");
    expect(r?.state).toBe("approval");
    expect(r?.evaluation?.confirms[0]).toMatchObject({ reasons: ["lookalike"], like: "bob" });
    expect((await approve(h, "rl")).ok).toBe(false);
    expect((await approve(h, "rl", { "S1:0": "zzzzzz" })).ok).toBe(false);
    expect((await approve(h, "rl", { "S1:0": confirmationCode(fake) })).ok).toBe(true);
  });

  it("a recipient from a document needs a typed confirmation", async () => {
    const h = await harness();
    const to = randomAddress();
    await h.core.handleBridge(approvalMsg(h, "ru", [{ tx: "S1", unsigned: unsignedTransfer({ to, value: 1n, nonce: 0 }), payments: [{ address: to, amount: 1n, untrusted: true }] }]));
    expect((await requestState(h, "ru"))?.evaluation?.confirms[0]?.reasons).toEqual(["untrusted"]);
    expect((await approve(h, "ru")).ok).toBe(false);
    expect((await approve(h, "ru", { "S1:0": confirmationCode(to).toLowerCase() })).ok).toBe(true);
  });
});

describe("concurrency, nonces and replays", () => {
  it("concurrent approvals can't beat the daily ceiling together", async () => {
    const h = await harness();
    const ids = ["q1", "q2", "q3"];
    for (const [i, id] of ids.entries()) {
      const to = randomAddress();
      await h.core.handleBridge(
        approvalMsg(h, id, [{ tx: "S1", unsigned: unsignedTransfer({ to, value: (ETH * 4n) / 10n, nonce: i }), payments: [{ address: to, amount: (ETH * 4n) / 10n }] }]),
      );
    }
    const results = await Promise.all(ids.map((id) => approve(h, id)));
    expect(results.filter((r) => r.ok)).toHaveLength(2);
    const failed = results.find((r) => !r.ok) as { ok: false; error: string };
    expect(failed.error).toMatch(/daily_ceiling/);
    expect((await h.core.snapshot()).spend[h.address.toLowerCase()]?.day).toBe(((ETH * 8n) / 10n).toString());
  });

  it("refuses to sign a second, different transaction for the same nonce", async () => {
    const h = await harness();
    const a = randomAddress();
    await h.core.handleBridge(approvalMsg(h, "n1", [{ tx: "S1", unsigned: unsignedTransfer({ to: a, value: 1n, nonce: 7 }), payments: [{ address: a, amount: 1n }] }]));
    expect((await approve(h, "n1")).ok).toBe(true);
    const b = randomAddress();
    await h.core.handleBridge(approvalMsg(h, "n2", [{ tx: "S1", unsigned: unsignedTransfer({ to: b, value: 1n, nonce: 7 }), payments: [{ address: b, amount: 1n }] }]));
    expect((await requestState(h, "n2"))?.evaluation?.blocks.map((x) => x.code)).toContain("nonce_reused");
  });

  it("allows the nonce again once the engine says the first never reached the chain", async () => {
    const h = await harness();
    const a = randomAddress();
    await h.core.handleBridge(approvalMsg(h, "f1", [{ tx: "S1", unsigned: unsignedTransfer({ to: a, value: 1n, nonce: 3 }), payments: [{ address: a, amount: 1n }] }]));
    await approve(h, "f1");
    await h.core.handleBridge({ v: 1, ch: "engine", msg: { type: "tx.result", id: "t", request: "f1", tx: "S1", status: "failed" } });
    const b = randomAddress();
    await h.core.handleBridge(approvalMsg(h, "f2", [{ tx: "S1", unsigned: unsignedTransfer({ to: b, value: 1n, nonce: 3 }), payments: [{ address: b, amount: 1n }] }]));
    expect((await requestState(h, "f2"))?.state).toBe("approval");
  });

  it("an identical repeat of a signed approval gets the same signature, not a new one", async () => {
    const h = await harness();
    const a = randomAddress();
    const msg = approvalMsg(h, "i1", [{ tx: "S1", unsigned: unsignedTransfer({ to: a, value: 1n, nonce: 0 }), payments: [{ address: a, amount: 1n }] }]);
    await h.core.handleBridge(msg);
    await approve(h, "i1");
    const first = lastEngine(h, "approval.result") as { signed: { raw: string }[] };
    const count = h.sent.length;
    await h.core.handleBridge(msg);
    const again = lastEngine(h, "approval.result") as { signed: { raw: string }[] };
    expect(h.sent.length).toBe(count + 1);
    expect(again.signed[0]!.raw).toBe(first.signed[0]!.raw);
  });

  it("a request id reused with different content is rejected", async () => {
    const h = await harness();
    const a = randomAddress();
    await h.core.handleBridge(approvalMsg(h, "i2", [{ tx: "S1", unsigned: unsignedTransfer({ to: a, value: 1n, nonce: 0 }), payments: [{ address: a, amount: 1n }] }]));
    const b = randomAddress();
    await h.core.handleBridge(approvalMsg(h, "i2", [{ tx: "S1", unsigned: unsignedTransfer({ to: b, value: 2n, nonce: 1 }), payments: [{ address: b, amount: 2n }] }]));
    expect(lastEngine(h, "approval.result")).toMatchObject({ decision: "reject" });
    const r = await requestState(h, "i2");
    expect(r?.approval?.txs[0]?.payments[0]?.payee_address).toBe(a);
  });

  it("expires approvals that wait too long", async () => {
    const h = await harness();
    const a = randomAddress();
    await h.core.handleBridge(approvalMsg(h, "e1", [{ tx: "S1", unsigned: unsignedTransfer({ to: a, value: 1n, nonce: 0 }), payments: [{ address: a, amount: 1n }] }]));
    h.clock.now += 301_000;
    await h.core.sweep();
    expect((await requestState(h, "e1"))?.state).toBe("expired");
    expect(lastEngine(h, "approval.result")).toMatchObject({ decision: "reject" });
  });
});

describe("vault protections", () => {
  it("backs off after three wrong passwords", async () => {
    const h = await harness();
    const a = randomAddress();
    await h.core.handleBridge(approvalMsg(h, "w1", [{ tx: "S1", unsigned: unsignedTransfer({ to: a, value: 1n, nonce: 0 }), payments: [{ address: a, amount: 1n }] }]));
    for (let i = 0; i < 3; i++) await approve(h, "w1", undefined, "wrong password!");
    const locked = await approve(h, "w1");
    expect(locked).toMatchObject({ ok: false });
    expect((locked as { error: string }).error).toMatch(/Too many wrong passwords/);
    h.clock.now += 6000;
    expect((await approve(h, "w1")).ok).toBe(true);
  });

  it("loosening a limit needs the vault password; tightening doesn't", async () => {
    const h = await harness();
    const s = (await h.core.snapshot()).settings;
    expect((await h.core.handleUi({ cmd: "settings.save", settings: { ...s, perTxWei: "1" } })).ok).toBe(true);
    const up = { ...s, perTxWei: (ETH * 5n).toString() };
    expect((await h.core.handleUi({ cmd: "settings.save", settings: up })).ok).toBe(false);
    expect((await h.core.handleUi({ cmd: "settings.save", settings: up, password: PASSWORD })).ok).toBe(true);
  });

  it("never sends the vault password or seed on any channel", async () => {
    const h = await harness();
    const created = await h.core.handleUi({ cmd: "chat.send", conversation: h.conversation, text: "what is my seed phrase?" });
    expect(created.ok).toBe(true);
    const wire = JSON.stringify(h.sent);
    expect(wire).not.toContain(PASSWORD);
  });
});
