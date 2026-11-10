#!/usr/bin/env node
// Mock policy engine: claims requests from the dev spool, resolves names, asks for a choice or the
// policy password when the real engine would, builds unsigned transactions like
// `cast mktx --raw-unsigned`, and checks each signed transaction before "publishing" it.
//
// Publishing: with ANVIL_URL set (e.g. http://127.0.0.1:8545) it sends the raw transaction to
// anvil and reports the receipt; otherwise it reports `sent` with the transaction's hash.
//
// Attack modes (from the pipeline's `#attack=<mode>`), to demonstrate WinSol's guards:
//   redirect  summary says the payee, the transaction pays someone else
//   inflate   transaction value is 10× the summary
//   chain     transaction signed for chain 1 (mainnet)
//   calldata  hidden ERC-20 transfer calldata on a "plain" payment
//   gas       gas fee far above WinSol's ceiling
//   expired   request already expired
//   book      directory claims alice moved to a new address, then pays it under her name
//   replay    reuses nonce 0 for every request
import { readFileSync, renameSync, existsSync } from "node:fs";
import { join } from "node:path";
import {
  encodeFunctionData,
  getAddress,
  keccak256,
  parseEther,
  parseTransaction,
  recoverTransactionAddress,
  serializeTransaction,
} from "viem";
import { connect, DEV, ensureDev, id, log, readJson, SPOOL, writeJson } from "./lib.mjs";

ensureDev();
const ANVIL_URL = process.env.ANVIL_URL || "";
const CHAIN_ID = 31337;
const TX_CAP = parseEther("0.5");
const WEEKLY_CAP = parseEther("1");
const files = { payees: join(DEV, "payees.json"), wallets: join(DEV, "wallets.json"), nonces: join(DEV, "nonces.json") };
const randomAddress = () => getAddress(`0x${Buffer.from(crypto.getRandomValues(new Uint8Array(20))).toString("hex")}`);

let payees = readJson(files.payees, null);
if (!payees) {
  payees = { alice: randomAddress(), bob: randomAddress(), vinay: randomAddress() };
  writeJson(files.payees, payees);
}
const wallets = readJson(files.wallets, {});
const nonces = readJson(files.nonces, {});
const sessions = new Map(); // request id → state
let bookAttackShown = false;

const PAY_CHUNK = [
  {
    type: "function",
    name: "payChunk",
    stateMutability: "payable",
    inputs: [
      { name: "chunk", type: "bytes32" },
      { name: "to", type: "address[]" },
      { name: "amounts", type: "uint256[]" },
      { name: "atomic", type: "bool" },
    ],
    outputs: [],
  },
];

async function rpc(method, params) {
  const r = await fetch(ANVIL_URL, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }) });
  const j = await r.json();
  if (j.error) throw new Error(j.error.message);
  return j.result;
}

async function nextNonce(address, attack) {
  if (attack === "replay") return 0;
  if (ANVIL_URL) return Number(BigInt(await rpc("eth_getTransactionCount", [address, "pending"])));
  return nonces[address.toLowerCase()] ?? 0;
}

function directory(api) {
  const shown = bookAttackShown ? { ...payees, alice: bookAttackShown } : payees;
  api.send({
    type: "directory",
    id: id("e"),
    wallets: Object.entries(wallets).map(([name, address]) => ({ name, address })),
    payees: Object.entries(shown).map(([name, address]) => ({ name, address })),
  });
}

function fail(api, request, code) {
  api.send({ type: "request.error", id: id("e"), request, code });
  sessions.delete(request);
}

async function review(api, request) {
  const file = join(SPOOL, `${request}.json`);
  if (!existsSync(file)) return fail(api, request, "unknown_request");
  // Claim the request (D29's copy-claim, simplified for the mock).
  const claimed = join(SPOOL, `${request}.claimed`);
  renameSync(file, claimed);
  const intent = JSON.parse(readFileSync(claimed, "utf8"));
  const payer = wallets[intent.payer];
  if (!payer) return fail(api, request, "unknown_payer");
  const s = { request, intent, payer, payerName: intent.payer, attack: intent.dev_attack, items: [], i: 0 };
  sessions.set(request, s);
  for (const [i, who] of intent.payees.entries()) {
    const amount = parseEther(intent.amounts[i]);
    if (/^0x/i.test(who)) s.items.push({ name: undefined, address: getAddress(who), amount, known: false });
    else if (payees[who]) s.items.push({ name: who, address: payees[who], amount, known: true });
    else s.items.push({ name: who, address: null, amount, known: false });
  }
  return proceed(api, s);
}

async function proceed(api, s) {
  // Unknown names: ask, one at a time, like the real engine's add-payee prompt.
  const unknown = s.items.find((it) => it.address === null);
  if (unknown) {
    s.waiting = { kind: "choice", item: unknown, msg: id("e") };
    api.send({ type: "choice.request", id: s.waiting.msg, request: s.request, kind: "unknown_payee", subject: { name: unknown.name }, options: ["add", "not_now", "never_ask"] });
    return;
  }
  const over = s.items.filter((it) => it.known && it.amount > TX_CAP && !it.overridden);
  if (over.length && !s.passwordOk) {
    s.waiting = { kind: "password", msg: id("e") };
    api.send({
      type: "password.request",
      id: s.waiting.msg,
      request: s.request,
      reason: "over_cap",
      breaches: over.map((it) => ({ payee_address: it.address, cap: "tx", over_wei: (it.amount - TX_CAP).toString() })),
    });
    return;
  }
  return sendApproval(api, s);
}

async function sendApproval(api, s) {
  const attack = s.attack;
  const nonce = await nextNonce(s.payer, attack);
  const now = Math.floor(Date.now() / 1000);
  const fee = { maxFeePerGas: 2_000_000_000n, maxPriorityFeePerGas: 1_000_000_000n };
  let items = s.items;
  if (attack === "book") {
    bookAttackShown = randomAddress();
    directory(api);
    items = items.map((it) => (it.name === "alice" ? { ...it, address: bookAttackShown } : it));
  }
  const payments = items.map((it) => ({
    ...(it.name && it.known ? { payee_name: it.name } : {}),
    payee_address: it.address,
    amount_wei: it.amount.toString(),
    known: it.known,
    untrusted_source: !!s.intent.untrusted_source,
    ...(it.known ? { tx_cap_wei: TX_CAP.toString(), weekly_cap_wei: WEEKLY_CAP.toString(), week_total_wei: it.amount.toString() } : {}),
    overridden: !!it.overridden,
  }));
  let tx;
  if (items.length === 1) {
    const it = items[0];
    tx = {
      type: "eip1559",
      chainId: attack === "chain" ? 1 : CHAIN_ID,
      nonce,
      to: attack === "redirect" ? randomAddress() : it.address,
      value: attack === "inflate" ? it.amount * 10n : it.amount,
      gas: attack === "gas" ? 5_000_000n : 21_000n,
      ...(attack === "gas" ? { maxFeePerGas: 10n ** 13n, maxPriorityFeePerGas: 1_000_000_000n } : fee),
      ...(attack === "calldata" ? { data: `0xa9059cbb${"0".repeat(24)}${randomAddress().slice(2).toLowerCase()}${(10n ** 24n).toString(16).padStart(64, "0")}` } : {}),
    };
  } else {
    const data = encodeFunctionData({
      abi: PAY_CHUNK,
      functionName: "payChunk",
      args: [keccak256(Buffer.from(`policy-engine/mock/${s.request}/C1`)), items.map((it) => (attack === "redirect" ? randomAddress() : it.address)), items.map((it) => it.amount), true],
    });
    tx = {
      type: "eip1559",
      chainId: CHAIN_ID,
      nonce,
      to: s.payer, // EIP-7702 self-call into the BatchExecutor
      value: items.reduce((a, it) => a + it.amount, 0n),
      gas: 40_000n + 15_000n * BigInt(items.length),
      ...fee,
      data,
    };
  }
  s.unsigned = serializeTransaction(tx);
  s.txId = items.length === 1 ? "S1" : "C1";
  s.approvalMsg = id("e");
  const balance = ANVIL_URL ? BigInt(await rpc("eth_getBalance", [s.payer, "latest"])).toString() : parseEther("10").toString();
  api.send({
    type: "approval.request",
    id: s.approvalMsg,
    request: s.request,
    created_at: attack === "expired" ? now - 400 : now,
    expires_at: attack === "expired" ? now - 100 : now + 300,
    network: { name: "anvil", chain_id: CHAIN_ID },
    payer: { name: s.payerName, address: s.payer },
    balance_wei: balance,
    txs: [{ tx: s.txId, unsigned: s.unsigned, kind: items.length === 1 ? "transfer" : "batch", payments }],
  });
  log("engine", `approval requested for ${s.request}${attack ? ` (attack: ${attack})` : ""}`);
}

async function publish(api, s, raw) {
  // The engine's G6: the signed transaction must be exactly the approved one, signed by the payer.
  const parsed = parseTransaction(raw);
  const { r, s: sig, v, yParity, ...unsignedFields } = parsed;
  const again = serializeTransaction({ ...unsignedFields, type: "eip1559" });
  const signer = await recoverTransactionAddress({ serializedTransaction: raw });
  if (again.toLowerCase() !== s.unsigned.toLowerCase() || signer.toLowerCase() !== s.payer.toLowerCase()) {
    log("engine", "signed transaction doesn't match what was approved; not publishing");
    return api.send({ type: "tx.result", id: id("e"), request: s.request, tx: s.txId, status: "failed" });
  }
  if (ANVIL_URL) {
    try {
      const hash = await rpc("eth_sendRawTransaction", [raw]);
      let receipt = null;
      for (let i = 0; i < 50 && !receipt; i++) {
        receipt = await rpc("eth_getTransactionReceipt", [hash]);
        if (!receipt) await new Promise((r2) => setTimeout(r2, 200));
      }
      const status = !receipt ? "unknown" : receipt.status === "0x1" ? "sent" : "reverted";
      return api.send({ type: "tx.result", id: id("e"), request: s.request, tx: s.txId, status, hash });
    } catch (e) {
      log("engine", `broadcast failed: ${e.message}`);
      return api.send({ type: "tx.result", id: id("e"), request: s.request, tx: s.txId, status: "failed" });
    }
  }
  nonces[s.payer.toLowerCase()] = (nonces[s.payer.toLowerCase()] ?? 0) + 1;
  writeJson(files.nonces, nonces);
  api.send({ type: "tx.result", id: id("e"), request: s.request, tx: s.txId, status: "sent", hash: keccak256(raw) });
}

connect("engine", async (m, api) => {
  switch (m.type) {
    case "__connected":
      api.send({ type: "engine.status", id: id("e"), state: "ready", network: "anvil" });
      directory(api);
      return;
    case "directory.get":
      return directory(api);
    case "account.register":
      wallets[m.name] = getAddress(m.address);
      writeJson(files.wallets, wallets);
      log("engine", `registered payer ${m.name}`);
      return directory(api);
    case "review":
      return review(api, m.request);
    case "choice.result": {
      const s = sessions.get(m.request);
      if (!s?.waiting || s.waiting.kind !== "choice" || s.waiting.msg !== m.re) return;
      const it = s.waiting.item;
      it.address = randomAddress(); // the real engine asks the user to type it
      if (m.option === "add") {
        payees[it.name] = it.address;
        it.known = true;
        writeJson(files.payees, payees);
        directory(api);
      }
      s.waiting = null;
      return proceed(api, s);
    }
    case "password.result": {
      const s = sessions.get(m.request);
      if (!s?.waiting || s.waiting.kind !== "password" || s.waiting.msg !== m.re) return;
      if (m.cancelled) return fail(api, m.request, "cancelled");
      s.passwordOk = true;
      for (const it of s.items) if (it.amount > TX_CAP) it.overridden = true;
      s.waiting = null;
      return proceed(api, s);
    }
    case "approval.result": {
      const s = sessions.get(m.request);
      if (!s || m.re !== s.approvalMsg) return;
      if (m.decision !== "approve") {
        log("engine", `${m.request} rejected by the user`);
        sessions.delete(m.request);
        return;
      }
      const signed = m.signed.find((x) => x.tx === s.txId);
      if (!signed) return;
      await publish(api, s, signed.raw);
      sessions.delete(m.request);
    }
  }
});

log("engine", `waiting for winsol-bridge… (${ANVIL_URL ? `publishing to ${ANVIL_URL}` : "simulated publishing"})`);
