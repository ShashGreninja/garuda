/**
 * End to end through the real bridge: the WinSol core (as the extension) ⇄ winsol-bridge (the
 * real Rust binary, over Native Messaging framing) ⇄ the mock pipeline and mock engine (separate
 * processes on the Unix sockets). Only Chrome's UI is missing.
 */
import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { chmodSync, existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { parseTransaction, type Hex } from "viem";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { WinsolCore } from "../src/core/core";
import { openWinsolDb } from "../src/core/db";
import { confirmationCode } from "../src/core/guards";
import { newId } from "../src/shared/text";
import { FAST_KDF, PASSWORD } from "./helpers";

const ROOT = resolve(__dirname, "..");
const BRIDGE_DIR = join(ROOT, "bridge");
const BRIDGE = join(BRIDGE_DIR, "target", "debug", "winsol-bridge");
const hasCargo = spawnSync("cargo", ["--version"]).status === 0;

let home: string;
let bridge: ChildProcess;
const procs: ChildProcess[] = [];
let core: WinsolCore;
let conversation: string;
const wire: string[] = [];

async function waitFor<T>(what: string, fn: () => Promise<T | undefined | null | false>, ms = 15_000): Promise<T> {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const v = await fn();
    if (v) return v;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`timed out waiting for ${what}`);
}

function startMock(name: "pipeline" | "engine") {
  const p = spawn(process.execPath, [join(ROOT, "dev", `mock-${name}.mjs`)], {
    cwd: ROOT,
    env: { ...process.env, WINSOL_HOME: home, MOCK_WALLETS: "savings" },
    stdio: ["ignore", "ignore", "pipe"],
  });
  p.stderr?.on("data", () => {});
  procs.push(p);
}

/** Request ids already seen, so each test waits for the request its own message created. */
const seen = new Set<string>();

const request = async (re: RegExp) => {
  const r = await waitFor("a new request", async () => {
    const s = await core.snapshot();
    return s.requests.find((x) => x.conversation === conversation && !seen.has(x.id) && re.test(x.state));
  });
  seen.add(r.id);
  return r;
};

describe.skipIf(!hasCargo)("end to end through winsol-bridge", () => {
  beforeAll(async () => {
    const build = spawnSync("cargo", ["build", "--quiet"], { cwd: BRIDGE_DIR, stdio: "inherit" });
    expect(build.status).toBe(0);
    expect(existsSync(BRIDGE)).toBe(true);

    home = mkdtempSync(join(tmpdir(), "winsol-e2e-"));
    chmodSync(home, 0o700);
    bridge = spawn(BRIDGE, [], { env: { ...process.env, WINSOL_HOME: home }, stdio: ["pipe", "pipe", "ignore"] });

    const db = await openWinsolDb(`e2e-${newId("db")}`);
    core = new WinsolCore({
      db,
      send: (out) => {
        const body = Buffer.from(JSON.stringify(out));
        wire.push(body.toString());
        const len = Buffer.alloc(4);
        len.writeUInt32LE(body.length);
        bridge.stdin!.write(Buffer.concat([len, body]));
        return true;
      },
      openApproval: () => {},
      notify: () => {},
      kdf: FAST_KDF,
    });
    core.setPort(true);

    let buf = Buffer.alloc(0);
    bridge.stdout!.on("data", (chunk: Buffer) => {
      buf = Buffer.concat([buf, chunk]);
      while (buf.length >= 4) {
        const n = buf.readUInt32LE(0);
        if (buf.length < 4 + n) break;
        const frame = JSON.parse(buf.subarray(4, 4 + n).toString());
        buf = buf.subarray(4 + n);
        void core.handleBridge(frame);
      }
    });

    startMock("engine");
    startMock("pipeline");
    await waitFor("both clients", async () => core.bridge.pipeline === "connected" && core.bridge.engine === "connected");

    const v = await core.handleUi({ cmd: "vault.create", password: PASSWORD });
    expect(v.ok).toBe(true);
    const address = (v as { data: { address: string } }).data.address;
    expect((await core.handleUi({ cmd: "account.register", address, name: "savings" })).ok).toBe(true);
    await waitFor("registration", async () => (await core.snapshot()).accounts[0]?.engineName === "savings");
    await waitFor("address book", async () => (await core.snapshot()).book.length >= 3);
    const c = await core.handleUi({ cmd: "conversation.new" });
    conversation = (c as { data: { id: string } }).data.id;
  }, 120_000);

  afterAll(() => {
    for (const p of procs) p.kill();
    bridge?.stdin?.end();
    bridge?.kill();
    if (home) rmSync(home, { recursive: true, force: true });
  });

  it("pay alice: chat → pipeline → engine → approval → signed → published", async () => {
    await core.handleUi({ cmd: "chat.send", conversation, text: "pay alice 0.01 eth" });
    const r = await request(/^approval$/);
    expect(r.evaluation?.blocks).toEqual([]);
    expect(r.evaluation?.txs[0]?.payments[0]?.bookName).toBe("alice");
    expect((await core.handleUi({ cmd: "approval.decide", request: r.id, decision: "approve", password: PASSWORD })).ok).toBe(true);
    const done = await waitFor("done", async () => (await core.snapshot()).requests.find((x) => x.id === r.id && x.state === "done"));
    expect(done.results?.S1?.status).toBe("sent");
    const msgs = (await core.snapshot()).messages[conversation]!;
    expect(msgs.some((m) => m.role === "ai")).toBe(true);
    expect(msgs.some((m) => m.role === "system" && m.code === "tx_sent")).toBe(true);
  });

  it("two payees become one payChunk batch, approved once", async () => {
    await core.handleUi({ cmd: "chat.send", conversation, text: "pay alice 0.01 eth and bob 0.02 eth" });
    const r = await request(/^approval$/);
    expect(r.evaluation?.txs[0]?.kind).toBe("batch");
    expect(r.evaluation?.txs[0]?.payments.map((p) => p.bookName)).toEqual(["alice", "bob"]);
    expect((await core.handleUi({ cmd: "approval.decide", request: r.id, decision: "approve", password: PASSWORD })).ok).toBe(true);
    await waitFor("done", async () => (await core.snapshot()).requests.find((x) => x.id === r.id && x.state === "done"));
  });

  it("an unknown payee goes through the engine's choice, then approval", async () => {
    await core.handleUi({ cmd: "chat.send", conversation, text: "pay carol 0.01 eth" });
    const r = await request(/^choice$/);
    expect(r.choice?.kind).toBe("unknown_payee");
    expect((await core.handleUi({ cmd: "choice.answer", request: r.id, option: "add" })).ok).toBe(true);
    await waitFor("approval", async () => (await core.snapshot()).requests.find((x) => x.id === r.id && x.state === "approval"));
    expect((await core.handleUi({ cmd: "approval.decide", request: r.id, decision: "reject" })).ok).toBe(true);
  });

  it("over the engine's cap asks for the policy password first", async () => {
    await core.handleUi({ cmd: "chat.send", conversation, text: "pay vinay 0.6 eth" });
    const r = await request(/^password$/);
    expect(r.password?.breaches[0]?.cap).toBe("tx");
    await core.handleUi({ cmd: "password.answer", request: r.id, password: "policy password" });
    // WinSol's own per-payment limit (0.5 ETH) still blocks it: two independent limits.
    const b = await waitFor("blocked", async () => (await core.snapshot()).requests.find((x) => x.id === r.id && x.state === "blocked"));
    expect(b.evaluation?.blocks.map((x) => x.code)).toContain("per_tx_ceiling");
  });

  for (const [attack, code] of [
    ["redirect", "transfer_mismatch"],
    ["inflate", "transfer_mismatch"],
    ["chain", "chain_mismatch"],
    ["calldata", "transfer_has_data"],
    ["gas", "gas_ceiling"],
    ["expired", "expired"],
    ["book", "book_conflict"],
  ] as const) {
    it(`a misbehaving engine (#attack=${attack}) is blocked: ${code}`, async () => {
      await core.handleUi({ cmd: "chat.send", conversation, text: `pay alice 0.01 eth #attack=${attack}` });
      const r = await request(/^blocked$/);
      expect(r.evaluation?.blocks.map((b) => b.code)).toContain(code);
    });
  }

  it("an invoice's address needs a typed confirmation", async () => {
    const payee = `0x${"5a".repeat(20)}`;
    const text = `INVOICE 42\nPay 0.02 ETH to ${payee}\n`;
    await core.handleUi({ cmd: "chat.attach", conversation, name: "invoice.txt", mime: "text/plain", size: text.length, data: Buffer.from(text).toString("base64") });
    const q = await waitFor("question", async () => {
      const msgs = (await core.snapshot()).messages[conversation]!;
      const m = [...msgs].reverse().find((x) => x.role === "ai" && x.kind === "question" && !x.answered);
      return m && m.role === "ai" && m.kind === "question" ? m : undefined;
    });
    await core.handleUi({ cmd: "chat.answer", conversation, question: q.question, option: "yes" });
    const r = await request(/^approval$/);
    const c = r.evaluation?.confirms[0];
    expect(c?.reasons).toContain("untrusted");
    expect((await core.handleUi({ cmd: "approval.decide", request: r.id, decision: "approve", password: PASSWORD })).ok).toBe(false);
    const ok = await core.handleUi({
      cmd: "approval.decide",
      request: r.id,
      decision: "approve",
      password: PASSWORD,
      typed: { [c!.key]: confirmationCode(c!.address) },
    });
    expect(ok.ok).toBe(true);
  });

  it("nothing secret ever crossed the wire, and every signed transaction decodes", () => {
    const all = wire.join("\n");
    expect(all).not.toContain(PASSWORD);
    const signed = wire
      .map((w) => JSON.parse(w))
      .filter((o) => o.msg?.type === "approval.result" && o.msg.decision === "approve")
      .flatMap((o) => o.msg.signed as { raw: Hex }[]);
    expect(signed.length).toBeGreaterThanOrEqual(3);
    for (const s of signed) expect(parseTransaction(s.raw).chainId).toBe(31337);
  });
});
