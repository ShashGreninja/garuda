/**
 * The extension's own checks on an approval request (PROTOCOL.md section 3), independent of the
 * engine. `evaluate` is pure: it decodes every transaction and compares it with the engine's
 * summary, WinSol's settings, its pinned address book and its accounts.
 *
 * Stateful checks (spend ceilings and the nonce ledger) live in ledgers.ts and run under the
 * account's lock at signing time.
 */
import type { ApprovalRequest } from "../shared/protocol";
import { checksum, sameAddress } from "../shared/text";
import type { AccountRec, BookRec } from "./db";
import type { Settings } from "./settings";
import { decodePayChunk, decodeUnsigned, type DecodedTx } from "./tx";

export type BlockCode =
  | "expired"
  | "network_disabled"
  | "chain_mismatch"
  | "not_eip1559"
  | "undecodable"
  | "noncanonical"
  | "already_signed"
  | "access_list"
  | "payer_unknown"
  | "contract_creation"
  | "transfer_mismatch"
  | "transfer_has_data"
  | "batch_target"
  | "batch_calldata"
  | "batch_mismatch"
  | "batch_value"
  | "gas_ceiling"
  | "fee_order"
  | "duplicate_nonce"
  | "book_conflict"
  | "book_name_mismatch"
  | "per_tx_ceiling"
  | "daily_ceiling"
  | "weekly_ceiling"
  | "nonce_reused";

export interface Block {
  code: BlockCode;
  tx?: string;
  payment?: number;
}

export interface Confirm {
  /** `${tx}:${paymentIndex}` */
  key: string;
  tx: string;
  payment: number;
  address: string;
  reasons: ("lookalike" | "untrusted")[];
  /** The saved name this address looks like. */
  like?: string;
}

export interface PaymentView {
  address: string;
  amountWei: string;
  engineName?: string;
  /** The name WinSol's pinned book has for this address. */
  bookName?: string;
  known: boolean;
  untrusted: boolean;
  overridden: boolean;
  oneOff: boolean;
  txCapWei?: string;
  weeklyCapWei?: string;
  weekTotalWei?: string;
}

export interface TxView {
  tx: string;
  kind: "transfer" | "batch";
  to: string | null;
  valueWei: string;
  chainId: number;
  nonce: number;
  gasMaxWei: string;
  payments: PaymentView[];
}

export interface Evaluation {
  blocks: Block[];
  confirms: Confirm[];
  txs: TxView[];
  totalWei: string;
  gasMaxWei: string;
  /** unsigned hash per tx id, for the nonce ledger */
  hashes: Record<string, string>;
  nonces: Record<string, number>;
}

export interface GuardContext {
  nowSec: number;
  accounts: AccountRec[];
  settings: Settings;
  book: BookRec[];
}

const hexBody = (a: string) => a.slice(2).toLowerCase();

/** Same first 4 and last 4 hex characters, different address: the address-poisoning pattern. */
export function looksLike(a: string, b: string): boolean {
  const x = hexBody(a);
  const y = hexBody(b);
  return x !== y && x.slice(0, 4) === y.slice(0, 4) && x.slice(-4) === y.slice(-4);
}

export function evaluate(req: ApprovalRequest, ctx: GuardContext): Evaluation {
  const blocks: Block[] = [];
  const confirms: Confirm[] = [];
  const txs: TxView[] = [];
  const hashes: Record<string, string> = {};
  const nonces: Record<string, number> = {};
  let total = 0n;
  let gasTotal = 0n;

  if (ctx.nowSec > req.expires_at) blocks.push({ code: "expired" });
  if (!ctx.settings.networks[req.network.name]) blocks.push({ code: "network_disabled" });
  const payer = ctx.accounts.find((a) => sameAddress(a.address, req.payer.address));
  if (!payer) blocks.push({ code: "payer_unknown" });

  const gasCeiling = BigInt(ctx.settings.gasCeilingWei);
  const byNameInBook = new Map(ctx.book.map((b) => [b.name, b]));
  const ownAddresses = ctx.accounts.map((a) => a.address);
  const seenNonces = new Set<number>();

  for (const t of req.txs) {
    const d = decodeUnsigned(t.unsigned);
    if (!d.ok) {
      blocks.push({ code: d.error, tx: t.tx });
      continue;
    }
    const tx: DecodedTx = d.tx;
    hashes[t.tx] = tx.unsignedHash;
    nonces[t.tx] = tx.nonce;
    if (tx.chainId !== req.network.chain_id) blocks.push({ code: "chain_mismatch", tx: t.tx });
    if (seenNonces.has(tx.nonce)) blocks.push({ code: "duplicate_nonce", tx: t.tx });
    seenNonces.add(tx.nonce);
    if (tx.maxPriorityFeePerGas > tx.maxFeePerGas) blocks.push({ code: "fee_order", tx: t.tx });
    const gasMax = tx.gas * tx.maxFeePerGas;
    if (gasMax > gasCeiling) blocks.push({ code: "gas_ceiling", tx: t.tx });
    gasTotal += gasMax;

    if (tx.to === null) {
      blocks.push({ code: "contract_creation", tx: t.tx });
    } else if (t.kind === "transfer") {
      const p = t.payments[0]!;
      if (tx.data !== "0x") blocks.push({ code: "transfer_has_data", tx: t.tx });
      if (!sameAddress(tx.to, p.payee_address) || tx.value !== BigInt(p.amount_wei)) {
        blocks.push({ code: "transfer_mismatch", tx: t.tx });
      }
    } else {
      const selfCall = sameAddress(tx.to, req.payer.address);
      const allowed = ctx.settings.batchContracts.some((c) => sameAddress(c, tx.to!));
      if (!selfCall && !allowed) blocks.push({ code: "batch_target", tx: t.tx });
      const call = decodePayChunk(tx.data);
      if (!call) {
        blocks.push({ code: "batch_calldata", tx: t.tx });
      } else {
        const same =
          call.to.length === t.payments.length &&
          call.amounts.length === t.payments.length &&
          t.payments.every(
            (p, i) => sameAddress(call.to[i]!, p.payee_address) && call.amounts[i] === BigInt(p.amount_wei),
          );
        if (!same) blocks.push({ code: "batch_mismatch", tx: t.tx });
        const sum = call.amounts.reduce((a, b) => a + b, 0n);
        if (tx.value !== sum) blocks.push({ code: "batch_value", tx: t.tx });
      }
    }

    const views: PaymentView[] = t.payments.map((p, i) => {
      total += BigInt(p.amount_wei);
      const bookByAddress = ctx.book.find((b) => sameAddress(b.address, p.payee_address));
      if (p.payee_name) {
        const pinned = byNameInBook.get(p.payee_name);
        if (pinned && !sameAddress(pinned.address, p.payee_address)) {
          blocks.push({ code: "book_conflict", tx: t.tx, payment: i });
        }
        if (bookByAddress && bookByAddress.name !== p.payee_name) {
          blocks.push({ code: "book_name_mismatch", tx: t.tx, payment: i });
        }
      }
      const reasons: Confirm["reasons"] = [];
      let like: string | undefined;
      if (!bookByAddress) {
        const similar =
          ctx.book.find((b) => looksLike(b.address, p.payee_address)) ??
          ownAddresses.map((a) => ({ name: "your own wallet", address: a })).find((b) => looksLike(b.address, p.payee_address));
        if (similar) {
          reasons.push("lookalike");
          like = similar.name;
        }
      }
      if (p.untrusted_source) reasons.push("untrusted");
      if (reasons.length) {
        confirms.push({
          key: `${t.tx}:${i}`,
          tx: t.tx,
          payment: i,
          address: checksum(p.payee_address),
          reasons,
          ...(like ? { like } : {}),
        });
      }
      return {
        address: checksum(p.payee_address),
        amountWei: p.amount_wei,
        ...(p.payee_name ? { engineName: p.payee_name } : {}),
        ...(bookByAddress ? { bookName: bookByAddress.name } : {}),
        known: p.known,
        untrusted: p.untrusted_source,
        overridden: p.overridden,
        oneOff: !p.payee_name && !bookByAddress,
        ...(p.tx_cap_wei ? { txCapWei: p.tx_cap_wei } : {}),
        ...(p.weekly_cap_wei ? { weeklyCapWei: p.weekly_cap_wei } : {}),
        ...(p.week_total_wei ? { weekTotalWei: p.week_total_wei } : {}),
      };
    });

    txs.push({
      tx: t.tx,
      kind: t.kind,
      to: tx.to ? checksum(tx.to) : null,
      valueWei: tx.value.toString(),
      chainId: tx.chainId,
      nonce: tx.nonce,
      gasMaxWei: gasMax.toString(),
      payments: views,
    });
  }

  return { blocks, confirms, txs, totalWei: total.toString(), gasMaxWei: gasTotal.toString(), hashes, nonces };
}

/** The text the user must type to confirm a flagged payment: the address's last 6 hex characters. */
export function confirmationCode(address: string): string {
  return checksum(address).slice(-6);
}

export function confirmsSatisfied(ev: Evaluation, typed: Record<string, string>): boolean {
  return ev.confirms.every((c) => (typed[c.key] ?? "").trim().toLowerCase() === confirmationCode(c.address).toLowerCase());
}
