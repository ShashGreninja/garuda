/**
 * Development-only preview: renders a WinSol page outside Chrome with a stubbed `chrome.runtime`
 * and a fixed snapshot, so the design can be checked with `npm run dev`.
 *
 *   /pages/preview.html?page=sidepanel | approval | options   (&empty=1 for empty states)
 *
 * Not part of the production build (vite.config.ts lists the build's entry points explicitly).
 * Addresses below are made-up public addresses; there are no keys here.
 */
import type { Evaluation } from "../core/guards";
import { DEFAULT_SETTINGS } from "../core/settings";
import type { ApprovalRequest } from "../shared/protocol";
import type { Snapshot } from "../shared/ui";

const now = Date.now();
const sec = Math.floor(now / 1000);
const me = "0x8c3a91f2d4e07b1a6c5e2f9d0b47a3e1c6d84be0";
const vinay = "0x3c44cdddb6a900fa2b585dd299e03d12fa4293bc";
const alice = "0x90f79bf6eb2c4f870365e785982e1f101e93b906";
const invoice = "0x5a5a91c27e4d0b8f1a2c3d4e5f60718293a4b5c6";

const approval: ApprovalRequest = {
  type: "approval.request",
  id: "e-1",
  request: "r-7f3a",
  created_at: sec - 20,
  expires_at: sec + 280,
  network: { name: "anvil", chain_id: 31337 },
  payer: { name: "savings", address: me },
  balance_wei: "1200000000000000000",
  txs: [
    {
      tx: "C1",
      unsigned: "0x02",
      kind: "batch",
      payments: [
        { payee_name: "vinay", payee_address: vinay, amount_wei: "10000000000000000", known: true, untrusted_source: false, tx_cap_wei: "500000000000000000", weekly_cap_wei: "1000000000000000000", week_total_wei: "410000000000000000", overridden: false },
        { payee_address: invoice, amount_wei: "20000000000000000", known: false, untrusted_source: true, overridden: false },
      ],
    },
  ],
};

const evaluation: Evaluation = {
  blocks: [],
  confirms: [{ key: "C1:1", tx: "C1", payment: 1, address: invoice, reasons: ["untrusted"] }],
  txs: [
    {
      tx: "C1",
      kind: "batch",
      to: me,
      valueWei: "30000000000000000",
      chainId: 31337,
      nonce: 4,
      gasMaxWei: "140000000000000",
      payments: [
        { address: vinay, amountWei: "10000000000000000", engineName: "vinay", bookName: "vinay", known: true, untrusted: false, overridden: false, oneOff: false, txCapWei: "500000000000000000", weeklyCapWei: "1000000000000000000", weekTotalWei: "410000000000000000" },
        { address: invoice, amountWei: "20000000000000000", known: false, untrusted: true, overridden: false, oneOff: true },
      ],
    },
  ],
  totalWei: "30000000000000000",
  gasMaxWei: "140000000000000",
  hashes: {},
  nonces: { C1: 4 },
};

const full: Snapshot = {
  bridge: { port: true, pipeline: "connected", engine: "connected", pipelineState: "ready", engineNetwork: "anvil" },
  vault: { exists: true, backedUp: true, hasSeed: true },
  accounts: [{ address: me, label: "Main", kind: "derived", index: 0, engineName: "savings", createdAt: now - 86_400_000 }],
  conversations: [{ id: "c-1", title: "PAY VINAY 0.01 ETH AND THE INVOICE", createdAt: now - 600_000, updatedAt: now - 20_000 }],
  messages: {
    "c-1": [
      { seq: 1, conversation: "c-1", at: now - 600_000, role: "user", kind: "text", text: "pay vinay 0.01 eth and the invoice I attached" },
      { seq: 2, conversation: "c-1", at: now - 590_000, role: "user", kind: "file", name: "invoice-42.pdf", mime: "application/pdf", size: 48_211 },
      { seq: 3, conversation: "c-1", at: now - 580_000, role: "ai", kind: "question", question: "q-1", text: "invoice-42.pdf asks for 0.02 ETH to 0x5a5a…b5c6. A changed address in a document is a common fraud trick. Pay it?", options: [{ id: "yes", label: "Yes, prepare it" }, { id: "no", label: "No" }], answered: "yes" },
      { seq: 4, conversation: "c-1", at: now - 570_000, role: "user", kind: "answer", question: "q-1", label: "Yes, prepare it" },
      { seq: 5, conversation: "c-1", at: now - 560_000, role: "ai", kind: "text", text: "Preparing 2 payments: 0.01 ETH to vinay and 0.02 ETH from the invoice. The policy engine checks it next." },
      { seq: 6, conversation: "c-1", at: now - 30_000, role: "system", kind: "status", code: "request_submitted", request: "r-7f3a" },
      { seq: 7, conversation: "c-1", at: now - 20_000, role: "system", kind: "status", code: "approval_waiting", request: "r-7f3a" },
      { seq: 8, conversation: "c-1", at: now - 10_000, role: "system", kind: "status", code: "request_blocked", request: "r-2b1c", detail: "transfer_mismatch" },
    ],
  },
  requests: [
    { id: "r-7f3a", conversation: "c-1", state: "approval", createdAt: now - 30_000, updatedAt: now - 20_000, approval, evaluation },
    {
      id: "r-2b1c",
      conversation: "c-1",
      state: "blocked",
      createdAt: now - 15_000,
      updatedAt: now - 10_000,
      approval: { ...approval, request: "r-2b1c" },
      evaluation: { ...evaluation, blocks: [{ code: "transfer_mismatch", tx: "S1" }, { code: "gas_ceiling", tx: "S1" }] },
    },
    {
      id: "r-9d0e",
      conversation: "c-1",
      state: "choice",
      createdAt: now - 5_000,
      updatedAt: now - 5_000,
      choice: { type: "choice.request", id: "e-3", request: "r-9d0e", kind: "unknown_payee", subject: { name: "carol" }, options: ["add", "not_now", "never_ask"] },
    },
  ],
  settings: DEFAULT_SETTINGS,
  book: [
    { name: "alice", address: alice, pinnedAt: now - 86_400_000 },
    { name: "vinay", address: vinay, pinnedAt: now - 86_400_000, conflict: { address: "0x1111111111111111111111111111111111111111", seenAt: now - 60_000 } },
  ],
  audit: [
    { seq: 3, at: now - 10_000, request: "r-2b1c", event: "approval.blocked", detail: "transfer_mismatch,gas_ceiling" },
    { seq: 2, at: now - 3_600_000, request: "r-11aa", event: "approval.signed", detail: "S1" },
    { seq: 1, at: now - 86_400_000, event: "vault.created" },
  ],
  spend: { [me]: { day: "410000000000000000", week: "410000000000000000" } },
};

const params = new URLSearchParams(location.search);
const empty = params.get("empty") === "1";
const snapshot: Snapshot = empty
  ? { ...full, vault: { exists: false, backedUp: false, hasSeed: false }, accounts: [], conversations: [{ ...full.conversations[0]!, title: "NEW CHAT" }], messages: { "c-1": [] }, requests: [], book: [], audit: [] }
  : full;

type Listener = (m: unknown) => void;
const listeners: Listener[] = [];
const port = {
  postMessage(m: { rid: number; cmd: string }) {
    setTimeout(() => {
      for (const l of listeners) {
        if (m.cmd === "snapshot") l({ type: "snapshot", data: snapshot });
        l({ type: "result", rid: m.rid, result: m.cmd === "snapshot" ? { ok: true, data: snapshot } : { ok: false, error: "Preview only: nothing is sent." } });
      }
    }, 30);
  },
  onMessage: { addListener: (f: Listener) => listeners.push(f) },
  onDisconnect: { addListener: () => {} },
  disconnect: () => {},
};
(globalThis as unknown as { chrome: unknown }).chrome = {
  runtime: { connect: () => port, id: "lhnbannbljhjgckbfmjdlgjhjdfeghjo", getURL: (p: string) => p, openOptionsPage: () => {} },
};

const page = params.get("page") ?? "sidepanel";
if (page === "approval") await import("../approval/main");
else if (page === "options") await import("../options/main");
else await import("../sidepanel/main");
