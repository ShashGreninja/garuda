/**
 * The extension's IndexedDB. Everything persistent lives here, so a service worker restart
 * loses nothing. Ledger updates use one transaction per change, so concurrent requests can't
 * interleave half-written state.
 */
import { openDB, type DBSchema, type IDBPDatabase } from "idb";
import type { ApprovalRequest, ChoiceRequest, PasswordRequest } from "../shared/protocol";
import type { Evaluation } from "./guards";

export interface AccountRec {
  /** lowercase */
  address: string;
  label: string;
  /** "derived" accounts use index i under m/44'/60'/0'/0/i; "imported" ones hold their own key in the vault. */
  kind: "derived" | "imported";
  index: number;
  /** Engine payer name, once registered. */
  engineName?: string;
  createdAt: number;
}

export interface ConversationRec {
  id: string;
  title: string;
  createdAt: number;
  updatedAt: number;
}

export type MessageRec = {
  seq?: number;
  conversation: string;
  at: number;
} & (
  | { role: "user"; kind: "text"; text: string }
  | { role: "user"; kind: "file"; name: string; mime: string; size: number }
  | { role: "user"; kind: "url"; url: string }
  | { role: "user"; kind: "answer"; question: string; label: string }
  | { role: "ai"; kind: "text"; text: string }
  | {
      role: "ai";
      kind: "question";
      question: string;
      text: string;
      options: { id: string; label: string }[];
      answered?: string;
    }
  | { role: "system"; kind: "status"; code: string; request?: string; detail?: string }
);

export type RequestState =
  | "submitted"
  | "choice"
  | "password"
  | "approval"
  | "blocked"
  | "awaiting_result"
  | "done"
  | "rejected"
  | "expired"
  | "error";

export interface TxOutcome {
  status: "sent" | "reverted" | "failed" | "unknown";
  hash?: string;
}

export interface RequestRec {
  id: string;
  conversation?: string;
  sha256?: string;
  state: RequestState;
  createdAt: number;
  updatedAt: number;
  choice?: ChoiceRequest;
  password?: PasswordRequest;
  approval?: ApprovalRequest;
  evaluation?: Evaluation;
  /** tx id → signed raw transaction */
  signed?: Record<string, string>;
  results?: Record<string, TxOutcome>;
  error?: string;
}

export interface NonceRec {
  /** `${chainId}:${address}:${nonce}` */
  key: string;
  unsignedHash: string;
  raw: string;
  request: string;
  tx: string;
  status: "signed" | "failed";
  at: number;
}

export interface SpendRec {
  seq?: number;
  account: string;
  chainId: number;
  wei: string;
  at: number;
  status: "reserved" | "committed" | "released";
  request: string;
  tx: string;
}

export interface BookRec {
  /** engine payee name */
  name: string;
  /** EIP-55 */
  address: string;
  pinnedAt: number;
  /** An address the engine later reported for this name that differs from the pinned one. */
  conflict?: { address: string; seenAt: number };
}

export interface AuditRec {
  seq?: number;
  at: number;
  request?: string;
  event: string;
  detail?: string;
}

export interface WinsolDB extends DBSchema {
  meta: { key: string; value: unknown };
  vault: { key: string; value: VaultRecord };
  accounts: { key: string; value: AccountRec };
  conversations: { key: string; value: ConversationRec };
  messages: { key: number; value: MessageRec; indexes: { conversation: string } };
  requests: { key: string; value: RequestRec };
  nonces: { key: string; value: NonceRec };
  spend: { key: number; value: SpendRec; indexes: { account: string } };
  book: { key: string; value: BookRec; indexes: { address: string } };
  audit: { key: number; value: AuditRec };
}

export interface VaultRecord {
  v: 1;
  kdf: { name: "scrypt"; N: number; r: number; p: number; dkLen: 32; salt: string };
  iv: string;
  ct: string;
  createdAt: number;
  backedUp: boolean;
  hasSeed: boolean;
}

export type DB = IDBPDatabase<WinsolDB>;

export function openWinsolDb(name = "winsol"): Promise<DB> {
  return openDB<WinsolDB>(name, 1, {
    upgrade(db) {
      db.createObjectStore("meta");
      db.createObjectStore("vault");
      db.createObjectStore("accounts", { keyPath: "address" });
      db.createObjectStore("conversations", { keyPath: "id" });
      db.createObjectStore("messages", { keyPath: "seq", autoIncrement: true }).createIndex(
        "conversation",
        "conversation",
      );
      db.createObjectStore("requests", { keyPath: "id" });
      db.createObjectStore("nonces", { keyPath: "key" });
      db.createObjectStore("spend", { keyPath: "seq", autoIncrement: true }).createIndex("account", "account");
      db.createObjectStore("book", { keyPath: "name" }).createIndex("address", "address");
      db.createObjectStore("audit", { keyPath: "seq", autoIncrement: true });
    },
  });
}
