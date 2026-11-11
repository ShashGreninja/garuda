/**
 * WinSol's core: everything the service worker does, without any `chrome.*` calls, so it can
 * run in tests against the real bridge.
 *
 * - Bridge input (`handleBridge`): pipeline messages become chat; engine messages drive the
 *   request state machine; bridge messages update connection state.
 * - Page input (`handleUi`): chat commands go to the pipeline; decisions go to the engine.
 * - Signing (`approve`): guards → typed confirmations → account lock → state checks → vault →
 *   sign → verify signer → record → send.
 *
 * Channel separation (DECISIONS D2, THREAT-MODEL A15): only engine-channel messages can create
 * or change a request, and only `approve` reaches the vault.
 */
import * as v from "valibot";
import {
  ApprovalRequest,
  EngineName,
  type ChoiceRequest,
  type EngineIn,
  type EngineOut,
  type Incoming,
  MAX_ATTACH_BYTES,
  type Outgoing,
  parseIncoming,
  type PasswordRequest,
  type PipelineIn,
  type PipelineOut,
} from "../shared/protocol";
import { base64ToBytes, checksum, clean, newId, sameAddress } from "../shared/text";
import { UiCommand, type BridgeView, type Snapshot, type UiResult } from "../shared/ui";
import type { AccountRec, DB, MessageRec, RequestRec } from "./db";
import { confirmsSatisfied, evaluate, type Block, type Evaluation } from "./guards";
import { recordSigning, settle, spendTotals, stateChecks } from "./ledgers";
import { DEFAULT_SETTINGS, loadSettings, loosens, type Settings } from "./settings";
import { decodeUnsigned, signDecoded, signerOf } from "./tx";
import {
  addImportedKey,
  checkPassword,
  createVault,
  DEFAULT_KDF,
  deriveAddress,
  importMnemonic,
  importPrivateKey,
  type KdfParams,
  verifyPassword,
  withPrivateKey,
  WrongPassword,
} from "./vault";

export interface CoreDeps {
  db: DB;
  send: (out: Outgoing) => boolean;
  openApproval: () => void;
  notify: () => void;
  now?: () => number;
  kdf?: KdfParams;
  lock?: <T>(name: string, fn: () => Promise<T>) => Promise<T>;
}

/** Choice and password prompts from the engine expire locally after this long. */
const PROMPT_TTL_MS = 10 * 60 * 1000;
const TERMINAL: RequestRec["state"][] = ["done", "rejected", "expired", "blocked", "error"];

export class UserError extends Error {}

type DistOmit<T, K extends PropertyKey> = T extends unknown ? Omit<T, K> : never;
type NewMessage = DistOmit<MessageRec, "at" | "seq">;

function memoryLock() {
  const tails = new Map<string, Promise<void>>();
  return async <T>(name: string, fn: () => Promise<T>): Promise<T> => {
    const prev = tails.get(name) ?? Promise.resolve();
    let release!: () => void;
    const mine = new Promise<void>((r) => (release = r));
    const tail = prev.then(() => mine);
    tails.set(name, tail);
    await prev;
    try {
      return await fn();
    } finally {
      release();
      if (tails.get(name) === tail) tails.delete(name);
    }
  };
}

function defaultLock() {
  const locks = (globalThis as { navigator?: { locks?: LockManager } }).navigator?.locks;
  if (locks) return <T>(name: string, fn: () => Promise<T>) => locks.request(name, fn) as Promise<T>;
  return memoryLock();
}

const SettingsSchema = v.strictObject({
  networks: v.strictObject({ sepolia: v.boolean(), anvil: v.boolean() }),
  perTxWei: v.pipe(v.string(), v.regex(/^[0-9]{1,30}$/)),
  dailyWei: v.pipe(v.string(), v.regex(/^[0-9]{1,30}$/)),
  weeklyWei: v.pipe(v.string(), v.regex(/^[0-9]{1,30}$/)),
  gasCeilingWei: v.pipe(v.string(), v.regex(/^[0-9]{1,30}$/)),
  batchContracts: v.pipe(v.array(v.pipe(v.string(), v.regex(/^0x[0-9a-fA-F]{40}$/))), v.maxLength(20)),
  autoOpenApproval: v.boolean(),
});

export class WinsolCore {
  private readonly db: DB;
  private readonly deps: CoreDeps;
  private readonly now: () => number;
  private readonly kdf: KdfParams;
  private readonly lock: <T>(name: string, fn: () => Promise<T>) => Promise<T>;
  bridge: BridgeView = { port: false, pipeline: "disconnected", engine: "disconnected" };
  /** outgoing message id → conversation, to attach bridge errors to the right chat */
  private outgoing = new Map<string, { conversation?: string; request?: string }>();

  constructor(deps: CoreDeps) {
    this.deps = deps;
    this.db = deps.db;
    this.now = deps.now ?? Date.now;
    this.kdf = deps.kdf ?? DEFAULT_KDF;
    this.lock = deps.lock ?? defaultLock();
  }

  // ======================================================================================
  // Bridge
  // ======================================================================================

  setPort(connected: boolean): void {
    this.bridge = connected
      ? { ...this.bridge, port: true }
      : { port: false, pipeline: "disconnected", engine: "disconnected" };
    this.deps.notify();
  }

  setPortError(message: string): void {
    this.bridge = { port: false, pipeline: "disconnected", engine: "disconnected", lastError: message.slice(0, 200) };
    this.deps.notify();
  }

  private send(out: Outgoing, ctx?: { conversation?: string; request?: string }): boolean {
    if (out.ch !== "bridge" && this.bridge[out.ch] !== "connected") return false;
    if (ctx) this.outgoing.set(out.msg.id, ctx);
    if (this.outgoing.size > 500) this.outgoing.delete(this.outgoing.keys().next().value!);
    return this.deps.send(out);
  }

  private sendEngine(msg: EngineOut, request?: string): boolean {
    return this.send({ v: 1, ch: "engine", msg }, request ? { request } : undefined);
  }

  private sendPipeline(msg: PipelineOut, conversation: string): boolean {
    return this.send({ v: 1, ch: "pipeline", msg }, { conversation });
  }

  async handleBridge(raw: unknown): Promise<void> {
    const parsed = parseIncoming(raw);
    if (!parsed.ok) {
      this.bridge = { ...this.bridge, lastError: parsed.error };
      await this.audit("protocol.invalid", undefined, parsed.error);
      this.deps.notify();
      return;
    }
    await this.route(parsed.value);
    this.deps.notify();
  }

  private async route(m: Incoming): Promise<void> {
    if (m.ch === "bridge") {
      if (m.msg.type === "bridge.status") {
        this.bridge = { ...this.bridge, port: true, pipeline: m.msg.pipeline, engine: m.msg.engine };
        if (m.msg.engine === "connected") this.sendEngine({ type: "directory.get", id: newId("d") });
      } else {
        this.bridge = { ...this.bridge, lastError: `bridge: ${m.msg.code}` };
        const ctx = m.msg.re ? this.outgoing.get(m.msg.re) : undefined;
        if (ctx?.conversation) await this.system(ctx.conversation, `bridge_${m.msg.code}`, undefined, m.msg.ch);
      }
      return;
    }
    if (m.ch === "pipeline") return this.onPipeline(m.msg);
    return this.onEngine(m.msg);
  }

  // ---- pipeline → chat ------------------------------------------------------------------

  private async onPipeline(msg: PipelineIn): Promise<void> {
    if (msg.type === "pipeline.status") {
      this.bridge = { ...this.bridge, pipelineState: msg.state };
      return;
    }
    const conv = await this.db.get("conversations", msg.conversation);
    if (!conv) {
      await this.audit("pipeline.unknown_conversation");
      return;
    }
    switch (msg.type) {
      case "chat.reply":
        await this.addMessage({ conversation: msg.conversation, role: "ai", kind: "text", text: clean(msg.text) });
        return;
      case "chat.question":
        await this.addMessage({
          conversation: msg.conversation,
          role: "ai",
          kind: "question",
          question: msg.question,
          text: clean(msg.text, 1000),
          options: msg.options.map((o) => ({ id: o.id, label: clean(o.label, 64) })),
        });
        return;
      case "chat.error":
        await this.system(msg.conversation, `pipeline_${msg.code}`);
        return;
      case "request.submitted": {
        if (await this.db.get("requests", msg.request)) return; // a repeat changes nothing
        const t = this.now();
        await this.db.put("requests", {
          id: msg.request,
          conversation: msg.conversation,
          sha256: msg.sha256,
          state: "submitted",
          createdAt: t,
          updatedAt: t,
        });
        await this.system(msg.conversation, "request_submitted", msg.request);
        if (!this.sendEngine({ type: "review", id: newId("rv"), request: msg.request }, msg.request)) {
          await this.system(msg.conversation, "engine_unreachable", msg.request);
        }
        return;
      }
    }
  }

  // ---- engine → requests ----------------------------------------------------------------

  private async onEngine(msg: EngineIn): Promise<void> {
    switch (msg.type) {
      case "engine.status":
        this.bridge = { ...this.bridge, engineNetwork: msg.network };
        return;
      case "directory":
        return this.onDirectory(msg.wallets, msg.payees);
      case "choice.request":
        return this.onPrompt(msg.request, { choice: msg }, "choice");
      case "password.request":
        return this.onPrompt(msg.request, { password: msg }, "password");
      case "approval.request":
        return this.onApproval(msg);
      case "tx.result":
        return this.onTxResult(msg.request, msg.tx, msg.status, msg.hash);
      case "request.error":
        return this.lock(`req:${msg.request}`, async () => {
          const rec = await this.db.get("requests", msg.request);
          if (!rec || TERMINAL.includes(rec.state)) return;
          await this.putRequest({ ...rec, state: "error", error: msg.code });
          if (rec.conversation) await this.system(rec.conversation, `engine_${msg.code}`, rec.id);
        });
    }
  }

  private async getOrCreateRequest(id: string): Promise<RequestRec> {
    const existing = await this.db.get("requests", id);
    if (existing) return existing;
    const t = this.now();
    return { id, state: "submitted", createdAt: t, updatedAt: t };
  }

  private async onPrompt(
    id: string,
    part: { choice?: ChoiceRequest; password?: PasswordRequest },
    state: "choice" | "password",
  ): Promise<void> {
    await this.lock(`req:${id}`, async () => {
      const rec = await this.getOrCreateRequest(id);
      if (TERMINAL.includes(rec.state) || rec.state === "awaiting_result") {
        await this.audit("engine.prompt_ignored", id, state);
        return;
      }
      const { choice: _c, password: _p, ...rest } = rec;
      await this.putRequest({ ...rest, ...part, state, updatedAt: this.now() });
      if ((await loadSettings(this.db)).autoOpenApproval) this.deps.openApproval();
    });
  }

  private async onApproval(msg: v.InferOutput<typeof ApprovalRequest>): Promise<void> {
    await this.lock(`req:${msg.request}`, async () => {
      const rec = await this.getOrCreateRequest(msg.request);
      if (rec.approval) {
        // An id may carry only one approval. An identical repeat after signing gets the same answer.
        const same = JSON.stringify(rec.approval.txs) === JSON.stringify(msg.txs);
        if (same && rec.signed && rec.state !== "rejected") {
          this.sendEngine({
            type: "approval.result",
            id: newId("ar"),
            re: msg.id,
            request: msg.request,
            decision: "approve",
            signed: Object.entries(rec.signed).map(([tx, raw]) => ({ tx, raw })),
          });
          return;
        }
        if (!same) {
          await this.audit("approval.id_reused", msg.request);
          this.reject(msg.id, msg.request);
          return;
        }
        return;
      }
      if (TERMINAL.includes(rec.state)) {
        this.reject(msg.id, msg.request);
        return;
      }
      const ev = await this.evaluateNow(msg);
      const blocked = await this.previewState(msg, ev);
      const all = [...ev.blocks, ...blocked];
      const { choice: _c, password: _p, ...rest } = rec;
      if (all.length) {
        const evaluation = { ...ev, blocks: all };
        await this.putRequest({ ...rest, approval: msg, evaluation, state: "blocked", updatedAt: this.now() });
        this.reject(msg.id, msg.request);
        await this.audit("approval.blocked", msg.request, all.map((b) => b.code).join(","));
        if (rec.conversation) await this.system(rec.conversation, "request_blocked", rec.id, blockSummary(all));
        if ((await loadSettings(this.db)).autoOpenApproval) this.deps.openApproval();
        return;
      }
      await this.putRequest({ ...rest, approval: msg, evaluation: ev, state: "approval", updatedAt: this.now() });
      if (rec.conversation) await this.system(rec.conversation, "approval_waiting", rec.id);
      if ((await loadSettings(this.db)).autoOpenApproval) this.deps.openApproval();
    });
  }

  private reject(re: string, request: string): void {
    this.sendEngine({ type: "approval.result", id: newId("ar"), re, request, decision: "reject", signed: [] });
  }

  private async evaluateNow(msg: v.InferOutput<typeof ApprovalRequest>): Promise<Evaluation> {
    const [accounts, settings, book] = await Promise.all([
      this.db.getAll("accounts"),
      loadSettings(this.db),
      this.db.getAll("book"),
    ]);
    return evaluate(msg, { nowSec: Math.floor(this.now() / 1000), accounts, settings, book });
  }

  private async previewState(msg: v.InferOutput<typeof ApprovalRequest>, ev: Evaluation): Promise<Block[]> {
    const settings = await loadSettings(this.db);
    const tx = this.db.transaction(["spend", "nonces"], "readonly");
    const r = await stateChecks(tx as never, msg, ev, settings, this.now());
    await tx.done;
    return r.blocks;
  }

  private async onTxResult(id: string, txId: string, status: "sent" | "reverted" | "failed" | "unknown", hash?: string) {
    await this.lock(`req:${id}`, async () => {
      const rec = await this.db.get("requests", id);
      if (!rec?.approval || !rec.signed || !(txId in rec.signed)) {
        await this.audit("engine.result_ignored", id, txId);
        return;
      }
      if (rec.results?.[txId]) return; // first result per transaction wins
      const results = { ...(rec.results ?? {}), [txId]: { status, ...(hash ? { hash } : {}) } };
      const done = rec.approval.txs.every((t) => results[t.tx]);
      const w = this.db.transaction(["spend", "nonces", "requests"], "readwrite");
      await settle(w as never, rec.approval, txId, status, rec.evaluation?.nonces[txId]);
      await w.objectStore("requests").put({ ...rec, results, state: done ? "done" : rec.state, updatedAt: this.now() });
      await w.done;
      await this.audit(`tx.${status}`, id, `${txId}${hash ? ` ${hash}` : ""}`);
      if (rec.conversation) await this.system(rec.conversation, `tx_${status}`, id, hash ?? txId);
    });
  }

  private async onDirectory(wallets: { name: string; address: string }[], payees: { name: string; address: string }[]) {
    const t = this.now();
    const w = this.db.transaction(["book", "accounts", "audit"], "readwrite");
    for (const p of payees) {
      const pinned = await w.objectStore("book").get(p.name);
      if (!pinned) {
        await w.objectStore("book").put({ name: p.name, address: checksum(p.address), pinnedAt: t });
      } else if (!sameAddress(pinned.address, p.address)) {
        if (!pinned.conflict || !sameAddress(pinned.conflict.address, p.address)) {
          await w.objectStore("book").put({ ...pinned, conflict: { address: checksum(p.address), seenAt: t } });
          await w.objectStore("audit").add({ at: t, event: "book.conflict", detail: p.name });
        }
      }
    }
    for (const wl of wallets) {
      const acct = await w.objectStore("accounts").get(wl.address.toLowerCase());
      if (acct && acct.engineName !== wl.name) await w.objectStore("accounts").put({ ...acct, engineName: wl.name });
    }
    await w.done;
  }

  // ======================================================================================
  // Pages
  // ======================================================================================

  async handleUi(raw: unknown): Promise<UiResult> {
    const p = v.safeParse(UiCommand, raw);
    if (!p.success) return { ok: false, error: "That request from the page was malformed." };
    try {
      const data = await this.command(p.output);
      this.deps.notify();
      return { ok: true, data };
    } catch (e) {
      this.deps.notify();
      if (e instanceof UserError) return { ok: false, error: e.message };
      if (e instanceof WrongPassword) return { ok: false, error: "WRONG VAULT PASSWORD." };
      await this.audit("internal_error", undefined, e instanceof Error ? e.name : "unknown");
      return { ok: false, error: e instanceof Error ? e.message : "Something went wrong." };
    }
  }

  private async command(c: UiCommand): Promise<unknown> {
    switch (c.cmd) {
      case "snapshot":
        return this.snapshot();
      case "conversation.new": {
        const t = this.now();
        const id = newId("c");
        await this.db.put("conversations", { id, title: "NEW CHAT", createdAt: t, updatedAt: t });
        return { id };
      }
      case "chat.send": {
        await this.requireConversation(c.conversation);
        await this.addMessage({ conversation: c.conversation, role: "user", kind: "text", text: c.text });
        this.pipelineOrSay(c.conversation, { type: "chat.send", id: newId("u"), conversation: c.conversation, text: c.text });
        return;
      }
      case "chat.attach": {
        await this.requireConversation(c.conversation);
        if (c.size > MAX_ATTACH_BYTES) throw new UserError("Files can be at most 8 MiB.");
        let bytes: Uint8Array;
        try {
          bytes = base64ToBytes(c.data);
        } catch {
          throw new UserError("The file couldn't be read.");
        }
        if (bytes.length !== c.size) throw new UserError("The file couldn't be read.");
        const name = clean(c.name, 128) || "file";
        await this.addMessage({ conversation: c.conversation, role: "user", kind: "file", name, mime: c.mime, size: c.size });
        this.pipelineOrSay(c.conversation, {
          type: "chat.attach",
          id: newId("u"),
          conversation: c.conversation,
          name,
          mime: c.mime,
          size: c.size,
          data: c.data,
        });
        return;
      }
      case "chat.url": {
        await this.requireConversation(c.conversation);
        const url = checkUrl(c.url);
        await this.addMessage({ conversation: c.conversation, role: "user", kind: "url", url });
        this.pipelineOrSay(c.conversation, { type: "chat.url", id: newId("u"), conversation: c.conversation, url });
        return;
      }
      case "chat.answer":
        return this.answerQuestion(c.conversation, c.question, c.option);
      case "chat.cancel":
        await this.requireConversation(c.conversation);
        this.pipelineOrSay(c.conversation, { type: "chat.cancel", id: newId("u"), conversation: c.conversation });
        return;
      case "approval.open":
        this.deps.openApproval();
        return;
      case "choice.answer":
        return this.answerChoice(c.request, c.option);
      case "password.answer":
        return this.answerPassword(c.request, c.password, c.cancelled === true);
      case "approval.decide":
        return c.decision === "reject"
          ? this.rejectRequest(c.request)
          : this.approve(c.request, c.password ?? "", c.typed ?? {});
      case "vault.create":
        return this.vaultCreate(c.password);
      case "vault.backedUp": {
        const rec = await this.requireVault();
        await this.db.put("vault", { ...rec, backedUp: true }, "main");
        return;
      }
      case "vault.importMnemonic":
        return this.vaultImport(c.password, () => importMnemonic(c.password, c.mnemonic, this.kdf));
      case "vault.importKey":
        return this.vaultImport(c.password, () => importPrivateKey(c.password, c.key, this.kdf));
      case "account.add":
        return this.accountAdd(c.password, c.label);
      case "account.importKey":
        return this.accountImport(c.password, c.key, c.label);
      case "account.label": {
        const a = await this.db.get("accounts", c.address.toLowerCase());
        if (!a) throw new UserError("No such account.");
        await this.db.put("accounts", { ...a, label: clean(c.label, 32) || a.label });
        return;
      }
      case "account.register": {
        const a = await this.db.get("accounts", c.address.toLowerCase());
        if (!a) throw new UserError("No such account.");
        const name = c.name.trim().toLowerCase();
        if (!v.is(EngineName, name)) throw new UserError("Names use a-z, 0-9, space, _ and -, up to 32 characters.");
        if (!this.sendEngine({ type: "account.register", id: newId("ac"), name, address: checksum(a.address) })) {
          throw new UserError("The engine isn't connected.");
        }
        this.sendEngine({ type: "directory.get", id: newId("d") });
        return;
      }
      case "settings.save":
        return this.saveSettings(c.settings, c.password);
      case "book.resolve":
        return this.resolveBook(c.name, c.accept, c.password);
      case "book.remove":
        await this.db.delete("book", c.name);
        await this.audit("book.removed", undefined, c.name);
        return;
      case "directory.refresh":
        if (!this.sendEngine({ type: "directory.get", id: newId("d") })) throw new UserError("The engine isn't connected.");
        return;
      case "bridge.reconnect":
        return; // handled by the service worker adapter
    }
  }

  private pipelineOrSay(conversation: string, msg: PipelineOut): void {
    if (!this.sendPipeline(msg, conversation)) void this.system(conversation, "pipeline_unreachable");
  }

  private async requireConversation(id: string) {
    const c = await this.db.get("conversations", id);
    if (!c) throw new UserError("That chat no longer exists.");
    return c;
  }

  private async answerQuestion(conversation: string, question: string, option: string) {
    const msgs = await this.db.getAllFromIndex("messages", "conversation", conversation);
    const q = [...msgs].reverse().find((m) => m.role === "ai" && m.kind === "question" && m.question === question);
    if (!q || q.role !== "ai" || q.kind !== "question") throw new UserError("That question is no longer open.");
    if (q.answered) throw new UserError("That question was already answered.");
    const opt = q.options.find((o) => o.id === option);
    if (!opt) throw new UserError("That isn't one of the options.");
    await this.db.put("messages", { ...q, answered: option });
    await this.addMessage({ conversation, role: "user", kind: "answer", question, label: opt.label });
    this.pipelineOrSay(conversation, { type: "chat.answer", id: newId("u"), conversation, question, option });
  }

  // ---- decisions -------------------------------------------------------------------------

  private async answerChoice(id: string, option: string) {
    await this.lock(`req:${id}`, async () => {
      const rec = await this.db.get("requests", id);
      if (!rec || rec.state !== "choice" || !rec.choice) throw new UserError("Nothing is waiting for that choice.");
      if (!rec.choice.options.includes(option)) throw new UserError("That isn't one of the options.");
      this.sendEngine({ type: "choice.result", id: newId("cr"), re: rec.choice.id, request: id, option }, id);
      const { choice: _c, ...rest } = rec;
      await this.putRequest({ ...rest, state: "submitted", updatedAt: this.now() });
      await this.audit("choice.answered", id, `${rec.choice.kind}:${option}`);
    });
  }

  private async answerPassword(id: string, password: string | undefined, cancelled: boolean) {
    await this.lock(`req:${id}`, async () => {
      const rec = await this.db.get("requests", id);
      if (!rec || rec.state !== "password" || !rec.password) throw new UserError("Nothing is waiting for a policy password.");
      if (!cancelled && (!password || password.length < 8)) throw new UserError("The policy password has at least 8 characters.");
      this.sendEngine(
        cancelled
          ? { type: "password.result", id: newId("pr"), re: rec.password.id, request: id, cancelled: true }
          : { type: "password.result", id: newId("pr"), re: rec.password.id, request: id, password: password! },
        id,
      );
      const { password: _p, ...rest } = rec;
      await this.putRequest({ ...rest, state: cancelled ? "rejected" : "submitted", updatedAt: this.now() });
      await this.audit(cancelled ? "password.cancelled" : "password.sent", id);
    });
  }

  private async rejectRequest(id: string) {
    await this.lock(`req:${id}`, async () => {
      const rec = await this.db.get("requests", id);
      if (!rec || rec.state !== "approval" || !rec.approval) throw new UserError("Nothing is waiting for approval.");
      this.reject(rec.approval.id, id);
      await this.putRequest({ ...rec, state: "rejected", updatedAt: this.now() });
      await this.audit("approval.rejected", id);
      if (rec.conversation) await this.system(rec.conversation, "request_rejected", id);
    });
  }

  /** The only path to a signature. */
  async approve(id: string, password: string, typed: Record<string, string>): Promise<void> {
    await this.lock(`req:${id}`, async () => {
      const rec = await this.db.get("requests", id);
      if (!rec || rec.state !== "approval" || !rec.approval) throw new UserError("Nothing is waiting for approval.");
      const req = rec.approval;
      if (Math.floor(this.now() / 1000) > req.expires_at) {
        await this.expire(rec);
        throw new UserError("This request expired. Ask again to get fresh gas and nonce values.");
      }
      // Settings, the book or the accounts may have changed since the card was shown.
      const ev = await this.evaluateNow(req);
      if (ev.blocks.length) {
        await this.block(rec, ev, ev.blocks);
        throw new UserError(`Blocked: ${blockSummary(ev.blocks)}.`);
      }
      if (!confirmsSatisfied(ev, typed)) throw new UserError("Type the last 6 characters of each flagged address to confirm it.");
      await this.checkBackoff();
      const vault = await this.requireVault();
      const account = await this.db.get("accounts", req.payer.address.toLowerCase());
      if (!account) throw new UserError("The paying account isn't in this vault.");
      const settings = await loadSettings(this.db);

      await this.lock(`lane:${req.network.chain_id}:${account.address}`, async () => {
        const pre = this.db.transaction(["spend", "nonces"], "readonly");
        const check = await stateChecks(pre as never, req, ev, settings, this.now());
        await pre.done;
        if (check.blocks.length) {
          await this.block(rec, ev, check.blocks);
          throw new UserError(`Blocked: ${blockSummary(check.blocks)}.`);
        }

        let signed: Record<string, string>;
        try {
          signed = await withPrivateKey(vault, password, { kind: account.kind, index: account.index, address: account.address }, (pk) => {
            const out: Record<string, string> = {};
            for (const t of req.txs) {
              if (check.reuse[t.tx]) {
                out[t.tx] = check.reuse[t.tx]!;
                continue;
              }
              const d = decodeUnsigned(t.unsigned);
              if (!d.ok) throw new Error("transaction no longer decodes");
              out[t.tx] = signDecoded(d.tx, pk);
            }
            return out;
          });
        } catch (e) {
          if (e instanceof WrongPassword) await this.recordFailure();
          throw e;
        }
        await this.db.delete("meta", "vaultFails");

        for (const raw of Object.values(signed)) {
          if (!sameAddress(await signerOf(raw as `0x${string}`), account.address)) throw new Error("signature check failed");
        }

        // One transaction: re-check, then record, so nothing can slip in between.
        const w = this.db.transaction(["spend", "nonces", "requests", "audit"], "readwrite");
        const again = await stateChecks(w as never, req, ev, settings, this.now());
        if (again.blocks.length) {
          w.abort();
          throw new UserError(`Blocked: ${blockSummary(again.blocks)}.`);
        }
        await recordSigning(w as never, req, ev, signed, check.reuse, this.now());
        await w.objectStore("requests").put({ ...rec, evaluation: ev, signed, state: "awaiting_result", updatedAt: this.now() });
        await w.objectStore("audit").add({
          at: this.now(),
          request: id,
          event: "approval.signed",
          detail: req.txs.map((t) => t.tx).join(","),
        });
        await w.done;

        this.sendEngine({
          type: "approval.result",
          id: newId("ar"),
          re: req.id,
          request: id,
          decision: "approve",
          signed: req.txs.map((t) => ({ tx: t.tx, raw: signed[t.tx]! })),
        });
        if (rec.conversation) await this.system(rec.conversation, "approval_signed", id);
      });
    });
  }

  private async block(rec: RequestRec, ev: Evaluation, blocks: Block[]) {
    await this.putRequest({ ...rec, evaluation: { ...ev, blocks }, state: "blocked", updatedAt: this.now() });
    if (rec.approval) this.reject(rec.approval.id, rec.id);
    await this.audit("approval.blocked", rec.id, blocks.map((b) => b.code).join(","));
    if (rec.conversation) await this.system(rec.conversation, "request_blocked", rec.id, blockSummary(blocks));
  }

  private async expire(rec: RequestRec) {
    await this.putRequest({ ...rec, state: "expired", updatedAt: this.now() });
    if (rec.approval) this.reject(rec.approval.id, rec.id);
    if (rec.state === "password" && rec.password) {
      this.sendEngine({ type: "password.result", id: newId("pr"), re: rec.password.id, request: rec.id, cancelled: true });
    }
    await this.audit("request.expired", rec.id);
    if (rec.conversation) await this.system(rec.conversation, "request_expired", rec.id);
  }

  /** Expires stale prompts. Call periodically and before building a snapshot. */
  async sweep(): Promise<void> {
    const now = this.now();
    for (const rec of await this.db.getAll("requests")) {
      if (TERMINAL.includes(rec.state) || rec.state === "awaiting_result" || rec.state === "submitted") continue;
      const stale =
        (rec.state === "approval" && rec.approval && Math.floor(now / 1000) > rec.approval.expires_at) ||
        ((rec.state === "choice" || rec.state === "password") && now - rec.updatedAt > PROMPT_TTL_MS);
      if (stale) await this.lock(`req:${rec.id}`, () => this.expire(rec));
    }
  }

  // ---- vault -----------------------------------------------------------------------------

  private async requireVault() {
    const rec = await this.db.get("vault", "main");
    if (!rec) throw new UserError("Create or import a wallet first (WinSol options).");
    return rec;
  }

  private async checkBackoff() {
    const f = (await this.db.get("meta", "vaultFails")) as { count: number; until: number } | undefined;
    if (f && f.until > this.now()) {
      throw new UserError(`Too many wrong passwords. Try again in ${Math.ceil((f.until - this.now()) / 1000)} s.`);
    }
  }

  private async recordFailure() {
    const f = ((await this.db.get("meta", "vaultFails")) as { count: number; until: number } | undefined) ?? { count: 0, until: 0 };
    const count = f.count + 1;
    const delay = count >= 3 ? Math.min(5000 * 2 ** (count - 3), 15 * 60 * 1000) : 0;
    await this.db.put("meta", { count, until: this.now() + delay }, "vaultFails");
    await this.audit("vault.wrong_password", undefined, String(count));
  }

  private async withPassword<T>(password: string, fn: () => Promise<T>): Promise<T> {
    await this.checkBackoff();
    try {
      const r = await fn();
      await this.db.delete("meta", "vaultFails");
      return r;
    } catch (e) {
      if (e instanceof WrongPassword) await this.recordFailure();
      throw e;
    }
  }

  private async vaultCreate(password: string) {
    if (await this.db.get("vault", "main")) throw new UserError("A wallet already exists.");
    const bad = checkPassword(password);
    if (bad) throw new UserError(bad);
    const { record, mnemonic, account } = await createVault(password, this.kdf);
    await this.saveNewVault(record, account.address, account.kind, account.index);
    await this.audit("vault.created");
    return { mnemonic, address: account.address };
  }

  private async vaultImport(password: string, run: () => Promise<{ record: import("./db").VaultRecord; account: { address: string; kind: "derived" | "imported"; index: number } }>) {
    if (await this.db.get("vault", "main")) throw new UserError("A wallet already exists.");
    const bad = checkPassword(password);
    if (bad) throw new UserError(bad);
    let res;
    try {
      res = await run();
    } catch (e) {
      throw new UserError(e instanceof Error ? e.message : "Import failed.");
    }
    await this.saveNewVault({ ...res.record, backedUp: true }, res.account.address, res.account.kind, res.account.index);
    await this.audit("vault.imported");
    return { address: res.account.address };
  }

  private async saveNewVault(record: import("./db").VaultRecord, address: string, kind: AccountRec["kind"], index: number) {
    const w = this.db.transaction(["vault", "accounts"], "readwrite");
    await w.objectStore("vault").put(record, "main");
    await w.objectStore("accounts").put({ address: address.toLowerCase(), label: "MAIN", kind, index, createdAt: this.now() });
    await w.done;
  }

  private async accountAdd(password: string, label: string) {
    const vault = await this.requireVault();
    if (!vault.hasSeed) throw new UserError("This wallet was imported from a single key; import another key instead.");
    const accounts = await this.db.getAll("accounts");
    const next = Math.max(-1, ...accounts.filter((a) => a.kind === "derived").map((a) => a.index)) + 1;
    const address = await this.withPassword(password, () => deriveAddress(vault, password, next));
    await this.db.put("accounts", {
      address: address.toLowerCase(),
      label: clean(label, 32) || `ACCOUNT ${next}`,
      kind: "derived",
      index: next,
      createdAt: this.now(),
    });
    return { address };
  }

  private async accountImport(password: string, key: string, label: string) {
    const vault = await this.requireVault();
    let res;
    try {
      res = await this.withPassword(password, () => addImportedKey(vault, password, key, this.kdf));
    } catch (e) {
      if (e instanceof WrongPassword) throw e;
      throw new UserError(e instanceof Error ? e.message : "Import failed.");
    }
    if (await this.db.get("accounts", res.account.address.toLowerCase())) throw new UserError("That account is already here.");
    const w = this.db.transaction(["vault", "accounts"], "readwrite");
    await w.objectStore("vault").put(res.record, "main");
    await w.objectStore("accounts").put({
      address: res.account.address.toLowerCase(),
      label: clean(label, 32) || "IMPORTED",
      kind: "imported",
      index: res.account.index,
      createdAt: this.now(),
    });
    await w.done;
    return { address: res.account.address };
  }

  // ---- settings and book -------------------------------------------------------------------

  private async saveSettings(raw: unknown, password?: string) {
    const p = v.safeParse(SettingsSchema, raw);
    if (!p.success) throw new UserError("Those settings aren't valid.");
    const next: Settings = { ...p.output, batchContracts: p.output.batchContracts.map((a) => checksum(a)) };
    const prev = await loadSettings(this.db);
    if (loosens(prev, next)) {
      const vault = await this.requireVault();
      await this.withPassword(password ?? "", () => verifyPassword(vault, password ?? ""));
      await this.audit("settings.loosened");
    }
    await this.db.put("meta", next, "settings");
  }

  private async resolveBook(name: string, accept: boolean, password?: string) {
    const rec = await this.db.get("book", name);
    if (!rec?.conflict) throw new UserError("No address change is waiting for that name.");
    if (accept) {
      const vault = await this.requireVault();
      await this.withPassword(password ?? "", () => verifyPassword(vault, password ?? ""));
      await this.db.put("book", { name, address: rec.conflict.address, pinnedAt: this.now() });
      await this.audit("book.accepted", undefined, name);
    } else {
      const { conflict: _c, ...kept } = rec;
      await this.db.put("book", kept);
      await this.audit("book.kept", undefined, name);
    }
  }

  // ---- storage helpers ---------------------------------------------------------------------

  private async putRequest(rec: RequestRec) {
    await this.db.put("requests", rec);
  }

  private async addMessage(m: NewMessage) {
    const t = this.now();
    const w = this.db.transaction(["messages", "conversations"], "readwrite");
    await w.objectStore("messages").add({ ...m, at: t } as MessageRec);
    const conv = await w.objectStore("conversations").get(m.conversation);
    if (conv) {
      const title =
        conv.title === "NEW CHAT" && m.role === "user" && m.kind === "text" ? m.text.slice(0, 40).toUpperCase() : conv.title;
      await w.objectStore("conversations").put({ ...conv, title, updatedAt: t });
    }
    await w.done;
  }

  private system(conversation: string, code: string, request?: string, detail?: string) {
    return this.addMessage({
      conversation,
      role: "system",
      kind: "status",
      code,
      ...(request ? { request } : {}),
      ...(detail ? { detail: detail.slice(0, 300) } : {}),
    });
  }

  private async audit(event: string, request?: string, detail?: string) {
    await this.db.add("audit", { at: this.now(), event, ...(request ? { request } : {}), ...(detail ? { detail: detail.slice(0, 300) } : {}) });
  }

  async snapshot(): Promise<Snapshot> {
    await this.sweep();
    const [vault, accounts, conversations, requests, settings, book, fails] = await Promise.all([
      this.db.get("vault", "main"),
      this.db.getAll("accounts"),
      this.db.getAll("conversations"),
      this.db.getAll("requests"),
      loadSettings(this.db),
      this.db.getAll("book"),
      this.db.get("meta", "vaultFails") as Promise<{ until: number } | undefined>,
    ]);
    conversations.sort((a, b) => b.updatedAt - a.updatedAt);
    const messages: Snapshot["messages"] = {};
    for (const c of conversations.slice(0, 30)) {
      const all = await this.db.getAllFromIndex("messages", "conversation", c.id);
      messages[c.id] = all.slice(-300);
    }
    const auditStore = this.db.transaction("audit").store;
    const audit = [];
    let cur = await auditStore.openCursor(null, "prev");
    while (cur && audit.length < 100) {
      audit.push(cur.value);
      cur = await cur.continue();
    }
    const spend: Snapshot["spend"] = {};
    const st = this.db.transaction(["spend"], "readonly");
    for (const a of accounts) {
      const t = await spendTotals(st as never, a.address, this.now());
      spend[a.address] = { day: t.day.toString(), week: t.week.toString() };
    }
    await st.done;
    return {
      bridge: this.bridge,
      vault: {
        exists: !!vault,
        backedUp: vault?.backedUp ?? false,
        hasSeed: vault?.hasSeed ?? false,
        ...(fails && fails.until > this.now() ? { lockedUntil: fails.until } : {}),
      },
      accounts: accounts.sort((a, b) => a.createdAt - b.createdAt),
      conversations,
      messages,
      requests: requests
        .sort((a, b) => b.updatedAt - a.updatedAt)
        .slice(0, 50)
        .map(({ signed: _s, ...r }) => r),
      settings: settings ?? DEFAULT_SETTINGS,
      book: book.sort((a, b) => a.name.localeCompare(b.name)),
      audit,
      spend,
    };
  }
}

export function blockSummary(blocks: Block[]): string {
  return [...new Set(blocks.map((b) => b.code))].join(", ");
}

function checkUrl(raw: string): string {
  let u: URL;
  try {
    u = new URL(raw.trim());
  } catch {
    throw new UserError("That isn't a valid link.");
  }
  if (u.protocol !== "https:" && u.protocol !== "http:") throw new UserError("Only http and https links can be read.");
  if (u.username || u.password) throw new UserError("Links with a username or password aren't accepted.");
  const s = u.toString();
  if (s.length > 2048) throw new UserError("That link is too long.");
  return s;
}
