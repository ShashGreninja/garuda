/**
 * Spend and nonce ledgers: the stateful checks that make concurrent requests safe.
 *
 * - Spend: every payment WinSol signs is recorded against its account as `reserved`, then
 *   `committed` (sent or outcome unknown) or `released` (reverted, or never reached the chain).
 *   Reserved and committed entries count toward the rolling 24-hour and 7-day ceilings, so a
 *   crash or a lost result over-counts rather than under-counts.
 * - Nonce: WinSol signs each (chain, account, nonce) once. The same unsigned bytes again get
 *   the stored signature back (idempotent); different bytes are refused, unless the engine
 *   reported the earlier transaction never reached the chain.
 *
 * Callers hold the account's lock (core.ts) and pass one readwrite transaction, so the check
 * and the write can't be split by another request.
 */
import type { IDBPTransaction, StoreNames } from "idb";
import type { ApprovalRequest } from "../shared/protocol";
import type { SpendRec, WinsolDB } from "./db";
import type { Block, Evaluation } from "./guards";
import type { Settings } from "./settings";

const DAY = 24 * 60 * 60 * 1000;
const WEEK = 7 * DAY;

type Tx = IDBPTransaction<WinsolDB, StoreNames<WinsolDB>[], "readonly" | "readwrite">;

export function nonceKey(chainId: number, account: string, nonce: number): string {
  return `${chainId}:${account.toLowerCase()}:${nonce}`;
}

export async function spendTotals(tx: Tx, account: string, nowMs: number): Promise<{ day: bigint; week: bigint }> {
  const recs = (await tx.objectStore("spend").index("account").getAll(account.toLowerCase())) as SpendRec[];
  let day = 0n;
  let week = 0n;
  for (const r of recs) {
    if (r.status === "released") continue;
    const age = nowMs - r.at;
    if (age < WEEK) week += BigInt(r.wei);
    if (age < DAY) day += BigInt(r.wei);
  }
  return { day, week };
}

export interface StateCheck {
  blocks: Block[];
  /** tx id → raw signed transaction already stored for identical bytes */
  reuse: Record<string, string>;
  /** amount this request would add to the spend ledger (excludes reused transactions) */
  addWei: bigint;
}

export async function stateChecks(
  tx: Tx,
  req: ApprovalRequest,
  ev: Evaluation,
  settings: Settings,
  nowMs: number,
): Promise<StateCheck> {
  const blocks: Block[] = [];
  const reuse: Record<string, string> = {};
  const account = req.payer.address.toLowerCase();
  const perTx = BigInt(settings.perTxWei);
  let add = 0n;

  for (const t of req.txs) {
    const nonce = ev.nonces[t.tx];
    const hash = ev.hashes[t.tx];
    if (nonce === undefined || hash === undefined) continue;
    const existing = await tx.objectStore("nonces").get(nonceKey(req.network.chain_id, account, nonce));
    if (existing && existing.status === "signed") {
      if (existing.unsignedHash === hash) {
        reuse[t.tx] = existing.raw;
        continue;
      }
      blocks.push({ code: "nonce_reused", tx: t.tx });
      continue;
    }
    t.payments.forEach((p, i) => {
      const amount = BigInt(p.amount_wei);
      if (amount > perTx) blocks.push({ code: "per_tx_ceiling", tx: t.tx, payment: i });
      add += amount;
    });
  }

  const totals = await spendTotals(tx, account, nowMs);
  if (totals.day + add > BigInt(settings.dailyWei)) blocks.push({ code: "daily_ceiling" });
  if (totals.week + add > BigInt(settings.weeklyWei)) blocks.push({ code: "weekly_ceiling" });
  return { blocks, reuse, addWei: add };
}

/** Records the signatures and spend reservations. Call in the same transaction as `stateChecks`. */
export async function recordSigning(
  tx: IDBPTransaction<WinsolDB, StoreNames<WinsolDB>[], "readwrite">,
  req: ApprovalRequest,
  ev: Evaluation,
  signed: Record<string, string>,
  reused: Record<string, string>,
  nowMs: number,
): Promise<void> {
  const account = req.payer.address.toLowerCase();
  for (const t of req.txs) {
    if (reused[t.tx]) continue;
    const raw = signed[t.tx];
    const nonce = ev.nonces[t.tx];
    const hash = ev.hashes[t.tx];
    if (!raw || nonce === undefined || !hash) throw new Error("missing signature");
    await tx.objectStore("nonces").put({
      key: nonceKey(req.network.chain_id, account, nonce),
      unsignedHash: hash,
      raw,
      request: req.request,
      tx: t.tx,
      status: "signed",
      at: nowMs,
    });
    for (const p of t.payments) {
      await tx.objectStore("spend").add({
        account,
        chainId: req.network.chain_id,
        wei: p.amount_wei,
        at: nowMs,
        status: "reserved",
        request: req.request,
        tx: t.tx,
      });
    }
  }
}

/** Applies an engine result to the ledgers. */
export async function settle(
  tx: IDBPTransaction<WinsolDB, StoreNames<WinsolDB>[], "readwrite">,
  req: ApprovalRequest,
  txId: string,
  status: "sent" | "reverted" | "failed" | "unknown",
  nonce: number | undefined,
): Promise<void> {
  const account = req.payer.address.toLowerCase();
  const store = tx.objectStore("spend");
  let cursor = await store.index("account").openCursor(account);
  while (cursor) {
    const r = cursor.value;
    if (r.request === req.request && r.tx === txId && r.status === "reserved") {
      // A revert moves no value; "failed" means it never reached the chain.
      const next: SpendRec["status"] = status === "reverted" || status === "failed" ? "released" : "committed";
      await cursor.update({ ...r, status: next });
    }
    cursor = await cursor.continue();
  }
  if (status === "failed" && nonce !== undefined) {
    const key = nonceKey(req.network.chain_id, account, nonce);
    const n = await tx.objectStore("nonces").get(key);
    if (n && n.request === req.request && n.tx === txId) await tx.objectStore("nonces").put({ ...n, status: "failed" });
  }
}
