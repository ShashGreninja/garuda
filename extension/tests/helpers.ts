/** Test helpers. No key or seed phrase is ever written here: everything is generated at runtime. */
import { serializeTransaction, encodeFunctionData, type Hex } from "viem";
import { WinsolCore } from "../src/core/core";
import { openWinsolDb } from "../src/core/db";
import type { Outgoing } from "../src/shared/protocol";
import { PAY_CHUNK_ABI } from "../src/core/tx";
import { newId } from "../src/shared/text";

export const PASSWORD = "test vault password 1";
export const FAST_KDF = { N: 2 ** 10, r: 8, p: 1 };
export const ETH = 10n ** 18n;

export function randomAddress(): string {
  const b = crypto.getRandomValues(new Uint8Array(20));
  return `0x${Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("")}`;
}

export interface Harness {
  core: WinsolCore;
  sent: Outgoing[];
  clock: { now: number };
  address: string;
  conversation: string;
  opened: number;
}

export async function harness(opts: { vault?: boolean } = {}): Promise<Harness> {
  const db = await openWinsolDb(`t-${newId("db")}`);
  const sent: Outgoing[] = [];
  const clock = { now: Date.UTC(2026, 10, 10, 12, 0, 0) };
  const h: Partial<Harness> = { sent, clock, opened: 0 };
  const core = new WinsolCore({
    db,
    send: (o) => {
      sent.push(o);
      return true;
    },
    openApproval: () => {
      h.opened = (h.opened ?? 0) + 1;
    },
    notify: () => {},
    now: () => clock.now,
    kdf: FAST_KDF,
  });
  h.core = core;
  await core.handleBridge({
    v: 1,
    ch: "bridge",
    msg: { type: "bridge.status", id: "b1", pipeline: "connected", engine: "connected", version: "0.1.0" },
  });
  if (opts.vault !== false) {
    const r = await core.handleUi({ cmd: "vault.create", password: PASSWORD });
    if (!r.ok) throw new Error(r.error);
    h.address = (r.data as { address: string }).address;
  }
  const c = await core.handleUi({ cmd: "conversation.new" });
  h.conversation = (c as { ok: true; data: { id: string } }).data.id;
  return h as Harness;
}

export function unsignedTransfer(o: { to: string; value: bigint; nonce: number; chainId?: number; gas?: bigint; maxFee?: bigint; data?: Hex }): Hex {
  return serializeTransaction({
    type: "eip1559",
    chainId: o.chainId ?? 31337,
    nonce: o.nonce,
    to: o.to as Hex,
    value: o.value,
    gas: o.gas ?? 21000n,
    maxFeePerGas: o.maxFee ?? 2_000_000_000n,
    maxPriorityFeePerGas: 1_000_000_000n,
    ...(o.data ? { data: o.data } : {}),
  });
}

export function unsignedBatch(o: { to: string; payees: string[]; amounts: bigint[]; nonce: number; value?: bigint }): Hex {
  const data = encodeFunctionData({
    abi: PAY_CHUNK_ABI,
    functionName: "payChunk",
    args: [`0x${"11".repeat(32)}`, o.payees as Hex[], o.amounts, true],
  });
  return serializeTransaction({
    type: "eip1559",
    chainId: 31337,
    nonce: o.nonce,
    to: o.to as Hex,
    value: o.value ?? o.amounts.reduce((a, b) => a + b, 0n),
    gas: 200_000n,
    maxFeePerGas: 2_000_000_000n,
    maxPriorityFeePerGas: 1_000_000_000n,
    data,
  });
}

export interface PaymentSpec {
  name?: string;
  address: string;
  amount: bigint;
  untrusted?: boolean;
}

export function approvalMsg(
  h: Harness,
  request: string,
  txs: { tx: string; unsigned: Hex; kind?: "transfer" | "batch"; payments: PaymentSpec[] }[],
  over: { created?: number; expires?: number; chainId?: number; network?: "anvil" | "sepolia" } = {},
) {
  const created = over.created ?? Math.floor(h.clock.now / 1000);
  return {
    v: 1,
    ch: "engine",
    msg: {
      type: "approval.request",
      id: newId("e"),
      request,
      created_at: created,
      expires_at: over.expires ?? created + 300,
      network: { name: over.network ?? "anvil", chain_id: over.chainId ?? 31337 },
      payer: { name: "savings", address: h.address },
      txs: txs.map((t) => ({
        tx: t.tx,
        unsigned: t.unsigned,
        kind: t.kind ?? "transfer",
        payments: t.payments.map((p) => ({
          ...(p.name ? { payee_name: p.name } : {}),
          payee_address: p.address,
          amount_wei: p.amount.toString(),
          known: !!p.name,
          untrusted_source: p.untrusted ?? false,
          overridden: false,
        })),
      })),
    },
  };
}

export async function submit(h: Harness, request: string) {
  await h.core.handleBridge({
    v: 1,
    ch: "pipeline",
    msg: { type: "request.submitted", id: newId("p"), conversation: h.conversation, request, sha256: "a".repeat(64) },
  });
}

export async function requestState(h: Harness, id: string) {
  const s = await h.core.snapshot();
  return s.requests.find((r) => r.id === id);
}

export function lastEngine(h: Harness, type: string) {
  return [...h.sent].reverse().find((o) => o.ch === "engine" && o.msg.type === type)?.msg as Record<string, unknown> | undefined;
}
