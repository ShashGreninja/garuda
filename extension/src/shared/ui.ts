/**
 * Messages between the extension's pages (side panel, approval window, options) and the
 * service worker. Pages send commands; the service worker answers and pushes snapshots.
 * Commands are validated in the core like any other input.
 */
import * as v from "valibot";
import type { AccountRec, AuditRec, BookRec, ConversationRec, MessageRec, RequestRec } from "../core/db";
import type { Settings } from "../core/settings";
import { ATTACH_MIMES, Id, MAX_TEXT } from "./protocol";

const Pw = v.pipe(v.string(), v.maxLength(256));
const Typed = v.record(v.pipe(v.string(), v.maxLength(40)), v.pipe(v.string(), v.maxLength(16)));

export const UiCommand = v.variant("cmd", [
  v.strictObject({ cmd: v.literal("snapshot") }),
  v.strictObject({ cmd: v.literal("conversation.new") }),
  v.strictObject({ cmd: v.literal("chat.send"), conversation: Id, text: v.pipe(v.string(), v.minLength(1), v.maxLength(MAX_TEXT)) }),
  v.strictObject({
    cmd: v.literal("chat.attach"),
    conversation: Id,
    name: v.pipe(v.string(), v.minLength(1), v.maxLength(128)),
    mime: v.picklist(ATTACH_MIMES),
    size: v.pipe(v.number(), v.integer(), v.minValue(1)),
    data: v.pipe(v.string(), v.maxLength(12 * 1024 * 1024)),
  }),
  v.strictObject({ cmd: v.literal("chat.url"), conversation: Id, url: v.pipe(v.string(), v.maxLength(2048)) }),
  v.strictObject({ cmd: v.literal("chat.answer"), conversation: Id, question: Id, option: Id }),
  v.strictObject({ cmd: v.literal("chat.cancel"), conversation: Id }),
  v.strictObject({ cmd: v.literal("approval.open") }),
  v.strictObject({ cmd: v.literal("choice.answer"), request: Id, option: Id }),
  v.strictObject({ cmd: v.literal("password.answer"), request: Id, password: v.optional(Pw), cancelled: v.optional(v.boolean()) }),
  v.strictObject({
    cmd: v.literal("approval.decide"),
    request: Id,
    decision: v.picklist(["approve", "reject"]),
    password: v.optional(Pw),
    typed: v.optional(Typed),
  }),
  v.strictObject({ cmd: v.literal("vault.create"), password: Pw }),
  v.strictObject({ cmd: v.literal("vault.backedUp") }),
  v.strictObject({ cmd: v.literal("vault.importMnemonic"), password: Pw, mnemonic: v.pipe(v.string(), v.maxLength(400)) }),
  v.strictObject({ cmd: v.literal("vault.importKey"), password: Pw, key: v.pipe(v.string(), v.maxLength(80)) }),
  v.strictObject({ cmd: v.literal("account.add"), password: Pw, label: v.pipe(v.string(), v.maxLength(32)) }),
  v.strictObject({ cmd: v.literal("account.importKey"), password: Pw, key: v.pipe(v.string(), v.maxLength(80)), label: v.pipe(v.string(), v.maxLength(32)) }),
  v.strictObject({ cmd: v.literal("account.label"), address: v.string(), label: v.pipe(v.string(), v.maxLength(32)) }),
  v.strictObject({ cmd: v.literal("account.register"), address: v.string(), name: v.pipe(v.string(), v.maxLength(32)) }),
  v.strictObject({ cmd: v.literal("settings.save"), settings: v.unknown(), password: v.optional(Pw) }),
  v.strictObject({ cmd: v.literal("book.resolve"), name: v.pipe(v.string(), v.maxLength(32)), accept: v.boolean(), password: v.optional(Pw) }),
  v.strictObject({ cmd: v.literal("book.remove"), name: v.pipe(v.string(), v.maxLength(32)) }),
  v.strictObject({ cmd: v.literal("directory.refresh") }),
  v.strictObject({ cmd: v.literal("bridge.reconnect") }),
]);
export type UiCommand = v.InferOutput<typeof UiCommand>;

export type UiResult = { ok: true; data?: unknown } | { ok: false; error: string };

export interface BridgeView {
  port: boolean;
  pipeline: "connected" | "disconnected";
  engine: "connected" | "disconnected";
  pipelineState?: string;
  engineNetwork?: string;
  lastError?: string;
}

export type RequestView = Omit<RequestRec, "signed">;

export interface Snapshot {
  bridge: BridgeView;
  vault: { exists: boolean; backedUp: boolean; hasSeed: boolean; lockedUntil?: number };
  accounts: AccountRec[];
  conversations: ConversationRec[];
  messages: Record<string, MessageRec[]>;
  requests: RequestView[];
  settings: Settings;
  book: BookRec[];
  audit: AuditRec[];
  spend: Record<string, { day: string; week: string }>;
}

/** Port name pages use to connect to the service worker. */
export const UI_PORT = "winsol-ui";
