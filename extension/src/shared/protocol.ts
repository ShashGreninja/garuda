/**
 * winsol-protocol/1 (docs/extension/PROTOCOL.md): strict schemas for every message the
 * extension receives, and builders for every message it sends.
 *
 * Every schema is a strictObject, so unknown fields are rejected. The bridge already checked
 * the type allowlist per channel; this checks every field again.
 */
import * as v from "valibot";

export const PROTOCOL_VERSION = 1 as const;

// ---- field types ------------------------------------------------------------------------
export const Id = v.pipe(v.string(), v.regex(/^[A-Za-z0-9_-]{1,64}$/));
const Code = v.pipe(v.string(), v.regex(/^[a-z_]{1,40}$/));
export const Wei = v.pipe(v.string(), v.regex(/^(0|[1-9][0-9]{0,77})$/));
export const Address = v.pipe(v.string(), v.regex(/^0x[0-9a-fA-F]{40}$/));
const Hex = v.pipe(v.string(), v.regex(/^0x(?:[0-9a-fA-F]{2})*$/), v.maxLength(262_144));
const TxHash = v.pipe(v.string(), v.regex(/^0x[0-9a-fA-F]{64}$/));
export const EngineName = v.pipe(v.string(), v.regex(/^[a-z0-9 _-]{1,32}$/));
const TxId = v.pipe(v.string(), v.regex(/^[A-Za-z0-9_-]{1,16}$/));
const text = (max: number) => v.pipe(v.string(), v.minLength(1), v.maxLength(max));
const Unix = v.pipe(v.number(), v.integer(), v.minValue(0), v.maxValue(2 ** 40));

const base = { id: Id, re: v.optional(Id) };

export const NETWORKS = { sepolia: 11155111, anvil: 31337 } as const;
export type NetworkName = keyof typeof NETWORKS;

// ---- pipeline → extension ---------------------------------------------------------------
const ChatReply = v.strictObject({ type: v.literal("chat.reply"), ...base, conversation: Id, text: text(4000) });
const ChatQuestion = v.strictObject({
  type: v.literal("chat.question"),
  ...base,
  conversation: Id,
  question: Id,
  text: text(1000),
  options: v.pipe(
    v.array(v.strictObject({ id: Id, label: text(64) })),
    v.minLength(1),
    v.maxLength(10),
    v.check((o) => new Set(o.map((x) => x.id)).size === o.length, "duplicate option ids"),
  ),
});
const RequestSubmitted = v.strictObject({
  type: v.literal("request.submitted"),
  ...base,
  conversation: Id,
  request: Id,
  sha256: v.pipe(v.string(), v.regex(/^[0-9a-f]{64}$/)),
});
const ChatError = v.strictObject({ type: v.literal("chat.error"), ...base, conversation: Id, code: Code });
const PipelineStatus = v.strictObject({
  type: v.literal("pipeline.status"),
  ...base,
  state: v.picklist(["ready", "busy", "model_unavailable"]),
});

export const PipelineIn = v.variant("type", [ChatReply, ChatQuestion, RequestSubmitted, ChatError, PipelineStatus]);
export type PipelineIn = v.InferOutput<typeof PipelineIn>;

// ---- engine → extension -----------------------------------------------------------------
export const CHOICE_OPTIONS = {
  unknown_payee: ["add", "not_now", "never_ask"],
  pick_mode: ["a", "b", "b1", "b2"],
} as const;
export type ChoiceKind = keyof typeof CHOICE_OPTIONS;

const ChoiceRequest = v.pipe(
  v.strictObject({
    type: v.literal("choice.request"),
    ...base,
    request: Id,
    kind: v.picklist(["unknown_payee", "pick_mode"]),
    subject: v.strictObject({ name: v.optional(EngineName), address: v.optional(Address) }),
    options: v.pipe(v.array(Id), v.minLength(1), v.maxLength(4)),
  }),
  v.check((m) => {
    const allowed: readonly string[] = CHOICE_OPTIONS[m.kind];
    return new Set(m.options).size === m.options.length && m.options.every((o) => allowed.includes(o));
  }, "options don't fit the kind"),
);

const PasswordRequest = v.strictObject({
  type: v.literal("password.request"),
  ...base,
  request: Id,
  reason: v.literal("over_cap"),
  breaches: v.pipe(
    v.array(v.strictObject({ payee_address: Address, cap: v.picklist(["tx", "weekly"]), over_wei: Wei })),
    v.minLength(1),
    v.maxLength(200),
  ),
});

export const Payment = v.strictObject({
  payee_name: v.optional(EngineName),
  payee_address: Address,
  amount_wei: Wei,
  known: v.boolean(),
  untrusted_source: v.boolean(),
  tx_cap_wei: v.optional(Wei),
  weekly_cap_wei: v.optional(Wei),
  week_total_wei: v.optional(Wei),
  overridden: v.boolean(),
});
export type Payment = v.InferOutput<typeof Payment>;

export const ApprovalTx = v.pipe(
  v.strictObject({
    tx: TxId,
    unsigned: Hex,
    kind: v.picklist(["transfer", "batch"]),
    payments: v.pipe(v.array(Payment), v.minLength(1), v.maxLength(100)),
  }),
  v.check((t) => t.kind !== "transfer" || t.payments.length === 1, "a transfer has exactly one payment"),
);
export type ApprovalTx = v.InferOutput<typeof ApprovalTx>;

export const ApprovalRequest = v.pipe(
  v.strictObject({
    type: v.literal("approval.request"),
    ...base,
    request: Id,
    created_at: Unix,
    expires_at: Unix,
    network: v.strictObject({ name: v.picklist(["sepolia", "anvil"]), chain_id: v.number() }),
    payer: v.strictObject({ name: EngineName, address: Address }),
    balance_wei: v.optional(Wei),
    txs: v.pipe(
      v.array(ApprovalTx),
      v.minLength(1),
      v.maxLength(100),
      v.check((t) => new Set(t.map((x) => x.tx)).size === t.length, "duplicate tx ids"),
    ),
  }),
  v.check((m) => NETWORKS[m.network.name] === m.network.chain_id, "network name and chain id disagree"),
  v.check(
    (m) => m.expires_at > m.created_at && m.expires_at - m.created_at <= 600,
    "expiry must be within 600 seconds of creation",
  ),
);
export type ApprovalRequest = v.InferOutput<typeof ApprovalRequest>;

const TxResult = v.strictObject({
  type: v.literal("tx.result"),
  ...base,
  request: Id,
  tx: TxId,
  status: v.picklist(["sent", "reverted", "failed", "unknown"]),
  hash: v.optional(TxHash),
});
const RequestError = v.strictObject({ type: v.literal("request.error"), ...base, request: Id, code: Code });
const NamedAddress = v.strictObject({ name: EngineName, address: Address });
const Directory = v.strictObject({
  type: v.literal("directory"),
  ...base,
  wallets: v.pipe(v.array(NamedAddress), v.maxLength(100)),
  payees: v.pipe(v.array(NamedAddress), v.maxLength(1000)),
});
const EngineStatus = v.strictObject({
  type: v.literal("engine.status"),
  ...base,
  state: v.picklist(["ready", "busy"]),
  network: v.picklist(["sepolia", "anvil"]),
});

export const EngineIn = v.variant("type", [
  ChoiceRequest,
  PasswordRequest,
  ApprovalRequest,
  TxResult,
  RequestError,
  Directory,
  EngineStatus,
]);
export type EngineIn = v.InferOutput<typeof EngineIn>;
export type ChoiceRequest = Extract<EngineIn, { type: "choice.request" }>;
export type PasswordRequest = Extract<EngineIn, { type: "password.request" }>;

// ---- bridge → extension -----------------------------------------------------------------
const Conn = v.picklist(["connected", "disconnected"]);
const BridgeStatus = v.strictObject({
  type: v.literal("bridge.status"),
  ...base,
  pipeline: Conn,
  engine: Conn,
  version: v.pipe(v.string(), v.maxLength(32)),
});
const BridgeError = v.strictObject({
  type: v.literal("bridge.error"),
  ...base,
  code: Code,
  ch: v.optional(v.picklist(["pipeline", "engine"])),
});
export const BridgeIn = v.variant("type", [BridgeStatus, BridgeError]);
export type BridgeIn = v.InferOutput<typeof BridgeIn>;

// ---- envelope ---------------------------------------------------------------------------
const Envelope = v.strictObject({ v: v.literal(1), ch: v.picklist(["pipeline", "engine", "bridge"]), msg: v.unknown() });

export type Incoming =
  | { ch: "pipeline"; msg: PipelineIn }
  | { ch: "engine"; msg: EngineIn }
  | { ch: "bridge"; msg: BridgeIn };

export type ParseResult = { ok: true; value: Incoming } | { ok: false; error: string };

/** Parses one frame from the bridge. Never throws. */
export function parseIncoming(raw: unknown): ParseResult {
  const env = v.safeParse(Envelope, raw);
  if (!env.success) return { ok: false, error: "invalid_envelope" };
  const { ch, msg } = env.output;
  if (ch === "pipeline") {
    const r = v.safeParse(PipelineIn, msg);
    return r.success ? { ok: true, value: { ch, msg: r.output } } : { ok: false, error: describe(r.issues) };
  }
  if (ch === "engine") {
    const r = v.safeParse(EngineIn, msg);
    return r.success ? { ok: true, value: { ch, msg: r.output } } : { ok: false, error: describe(r.issues) };
  }
  const r = v.safeParse(BridgeIn, msg);
  return r.success ? { ok: true, value: { ch, msg: r.output } } : { ok: false, error: describe(r.issues) };
}

function describe(issues: readonly v.BaseIssue<unknown>[]): string {
  const first = issues[0];
  if (!first) return "invalid_message";
  const path = first.path?.map((p) => String(p.key)).join(".") ?? "";
  // Only the path and the schema's own message: never the offending value.
  return `invalid_message${path ? ` at ${path}` : ""}: ${first.message.slice(0, 120)}`;
}

// ---- extension → clients ----------------------------------------------------------------
export type PipelineOut =
  | { type: "chat.send"; id: string; conversation: string; text: string }
  | { type: "chat.attach"; id: string; conversation: string; name: string; mime: AttachMime; size: number; data: string }
  | { type: "chat.url"; id: string; conversation: string; url: string }
  | { type: "chat.answer"; id: string; conversation: string; question: string; option: string }
  | { type: "chat.cancel"; id: string; conversation: string };

export type EngineOut =
  | { type: "review"; id: string; request: string }
  | { type: "choice.result"; id: string; re: string; request: string; option: string }
  | { type: "password.result"; id: string; re: string; request: string; password?: string; cancelled?: true }
  | {
      type: "approval.result";
      id: string;
      re: string;
      request: string;
      decision: "approve" | "reject";
      signed: { tx: string; raw: string }[];
    }
  | { type: "directory.get"; id: string }
  | { type: "account.register"; id: string; name: string; address: string };

export type BridgeOut = { type: "bridge.status.get"; id: string };

export type Outgoing =
  | { v: 1; ch: "pipeline"; msg: PipelineOut }
  | { v: 1; ch: "engine"; msg: EngineOut }
  | { v: 1; ch: "bridge"; msg: BridgeOut };

export const ATTACH_MIMES = ["application/pdf", "image/png", "image/jpeg", "image/webp", "text/plain"] as const;
export type AttachMime = (typeof ATTACH_MIMES)[number];
export const MAX_ATTACH_BYTES = 8 * 1024 * 1024;
export const MAX_TEXT = 4000;
