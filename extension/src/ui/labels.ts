/**
 * Every code shown to the user gets its words here, in the extension. Neither the engine nor the
 * pipeline can word a status, an option or a block reason (PROTOCOL.md section 2).
 */
import type { BlockCode } from "../core/guards";

export const BLOCK_LABELS: Record<BlockCode, string> = {
  expired: "The request expired before it was approved.",
  network_disabled: "That network is switched off in WinSol's limits.",
  chain_mismatch: "The transaction is for a different chain than the request says.",
  not_eip1559: "Only standard EIP-1559 transactions are signed.",
  undecodable: "The transaction couldn't be decoded.",
  noncanonical: "The transaction bytes aren't in standard form.",
  already_signed: "The engine sent a transaction that was already signed.",
  access_list: "Transactions with access lists aren't signed.",
  payer_unknown: "The paying account isn't in this wallet.",
  contract_creation: "The transaction would deploy a contract.",
  transfer_mismatch: "The transaction pays a different address or amount than the summary shows.",
  transfer_has_data: "A plain payment carried hidden contract data.",
  batch_target: "The batch goes to a contract you haven't allowed.",
  batch_calldata: "The batch call couldn't be decoded as payChunk.",
  batch_mismatch: "The batch pays different people or amounts than the summary shows.",
  batch_value: "The batch sends more ETH than its payments add up to.",
  gas_ceiling: "The gas fee could exceed WinSol's gas limit.",
  fee_order: "The tip is larger than the maximum fee.",
  duplicate_nonce: "Two transactions in the request use the same nonce.",
  book_conflict: "A saved name points at a different address than the one you saved.",
  book_name_mismatch: "This address is saved under a different name.",
  per_tx_ceiling: "A payment is larger than WinSol's per-payment limit.",
  daily_ceiling: "This would go over WinSol's 24-hour limit for the account.",
  weekly_ceiling: "This would go over WinSol's 7-day limit for the account.",
  nonce_reused: "WinSol already signed a different transaction with this nonce.",
};

/** System messages in the chat. `detail` is code-derived text only (a hash or a list of codes). */
export function systemText(code: string, request?: string, detail?: string): { text: string; bad: boolean } {
  const r = request ? ` ${request.toUpperCase()}` : "";
  const map: Record<string, [string, boolean]> = {
    request_submitted: [`Request${r} handed to the policy engine for checks.`, false],
    approval_waiting: [`Request${r} is checked and waiting for your approval in the approval window.`, false],
    approval_signed: [`Request${r} approved and signed. The engine is sending it.`, false],
    request_rejected: [`Request${r} rejected. Nothing was signed.`, true],
    request_blocked: [`Request${r} blocked by WinSol. Nothing was signed.${detail ? ` Reason: ${detail}.` : ""}`, true],
    request_expired: [`Request${r} expired. Nothing was signed.`, true],
    tx_sent: [`Sent.${detail ? ` Tx ${detail}` : ""}`, false],
    tx_reverted: [`The transaction was mined but reverted. No ETH moved.${detail ? ` Tx ${detail}` : ""}`, true],
    tx_failed: [`The transaction never reached the chain.`, true],
    tx_unknown: [`The engine couldn't confirm the outcome. Check the explorer.${detail ? ` Tx ${detail}` : ""}`, true],
    pipeline_unreachable: ["The AI pipeline isn't connected. Start it, then try again.", true],
    engine_unreachable: ["The policy engine isn't connected. Start it, then try again.", true],
    bridge_not_connected: ["That part of WinSol isn't connected right now.", true],
  };
  const hit = map[code];
  if (hit) return { text: hit[0], bad: hit[1] };
  if (code.startsWith("engine_")) return { text: `The policy engine stopped request${r}: ${code.slice(7).replace(/_/g, " ")}.`, bad: true };
  if (code.startsWith("pipeline_")) return { text: `The AI pipeline stopped: ${code.slice(9).replace(/_/g, " ")}.`, bad: true };
  if (code.startsWith("bridge_")) return { text: `Bridge error: ${code.slice(7).replace(/_/g, " ")}.`, bad: true };
  return { text: code.replace(/_/g, " "), bad: false };
}

export const CHOICE_TITLES = {
  unknown_payee: "This payee isn't in your list",
  pick_mode: "How should this multi-payee run be sent?",
} as const;

export const CHOICE_LABELS: Record<string, string> = {
  add: "Add to payees",
  not_now: "Not now",
  never_ask: "Never ask again",
  a: "Separate transactions",
  b: "One batch (all or nothing)",
  b1: "Batch per chunk",
  b2: "Batch, refund failures",
};

export const STATE_LABELS: Record<string, string> = {
  submitted: "WITH ENGINE",
  choice: "NEEDS A CHOICE",
  password: "NEEDS POLICY PASSWORD",
  approval: "AWAITING APPROVAL",
  blocked: "BLOCKED",
  awaiting_result: "SENDING",
  done: "DONE",
  rejected: "REJECTED",
  expired: "EXPIRED",
  error: "STOPPED",
};
