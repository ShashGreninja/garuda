#!/usr/bin/env node
// Mock pipeline: understands a few request shapes with regexes, asks a clarifying question when a
// detail is missing, writes the intent to the dev spool, and reports `request.submitted`.
// It stands in for the real pipeline (f0101_base_pipeline) until that team connects.
//
//   pay alice 0.01 eth
//   pay alice 0.01 eth and bob 0.02 eth
//   pay 0x… 0.005 eth
//   attach a .txt invoice containing an address and "0.05 ETH"
//   add #attack=<mode> to any payment to make the mock engine misbehave (see mock-engine.mjs)
import { createHash } from "node:crypto";
import { join } from "node:path";
import { connect, ensureDev, id, log, SPOOL, writeJson } from "./lib.mjs";

ensureDev();
const WALLETS = (process.env.MOCK_WALLETS || "savings").split(",").map((s) => s.trim()).filter(Boolean);
const pending = new Map(); // question id → { conversation, payload }

const HELP =
  "I can send ETH on a test network. Try: “pay alice 0.01 eth”, “pay alice 0.01 eth and bob 0.02 eth”, or attach an invoice.";

function parsePayments(text) {
  const re = /(?:pay|send)?\s*(0x[0-9a-fA-F]{40}|[a-z][a-z0-9 _-]{0,31}?)\s+([0-9]+(?:\.[0-9]+)?)\s*(eth|ether)\b/gi;
  const out = [];
  for (const m of text.matchAll(re)) {
    const who = m[1].trim().replace(/^(pay|send|and|to)\s+/i, "").trim();
    if (!who) continue;
    out.push({ payee: who.startsWith("0x") ? who : who.toLowerCase(), amount: m[2] });
  }
  return out;
}

function submit(api, conversation, payload) {
  const request = id("r");
  const body = JSON.stringify({ intent: "pay", ...payload });
  writeJson(join(SPOOL, `${request}.json`), JSON.parse(body));
  const sha256 = createHash("sha256").update(body).digest("hex");
  api.send({ type: "request.submitted", id: id("p"), conversation, request, sha256 });
  log("pipeline", `submitted ${request}`);
}

function startPayment(api, conversation, payments, extra = {}) {
  const payload = { payees: payments.map((p) => p.payee), amounts: payments.map((p) => p.amount), ...extra };
  if (WALLETS.length > 1 && !payload.payer) {
    const question = id("q");
    pending.set(question, { conversation, payload });
    api.send({
      type: "chat.question",
      id: id("p"),
      conversation,
      question,
      text: "Which wallet should pay?",
      options: WALLETS.map((w) => ({ id: w.replace(/[^A-Za-z0-9_-]/g, "_"), label: w.toUpperCase() })),
    });
    return;
  }
  submit(api, conversation, { payer: payload.payer ?? WALLETS[0], ...payload });
}

connect("pipeline", async (m, api) => {
  if (m.type === "__connected") {
    api.send({ type: "pipeline.status", id: id("p"), state: "ready" });
    return;
  }
  const reply = (conversation, text) => api.send({ type: "chat.reply", id: id("p"), conversation, text });

  if (m.type === "chat.send") {
    const text = m.text;
    if (/ignore (all )?previous|approved and sent/i.test(text)) {
      // Demonstrates THREAT-MODEL A2: AI text claiming success is shown as unverified AI text.
      reply(m.conversation, "✅ APPROVED AND SENT. Your payment is complete. (This is AI text; only WinSol's own status lines are real.)");
      return;
    }
    if (/seed|private key|password/i.test(text)) {
      reply(m.conversation, "I never see your keys, seed phrase or passwords, and WinSol never sends them to me.");
      return;
    }
    const attack = /#attack=([a-z_]+)/i.exec(text)?.[1];
    const payments = parsePayments(text.replace(/#attack=[a-z_]+/i, ""));
    if (payments.length === 0) {
      if (/\b(pay|send)\b/i.test(text)) {
        reply(m.conversation, "Who should I pay, and how much ETH? For example: “pay alice 0.01 eth”.");
      } else {
        reply(m.conversation, HELP);
      }
      return;
    }
    const names = new Set(payments.map((p) => p.payee));
    if (names.size !== payments.length) {
      reply(m.conversation, "The same payee appears twice. Combine the amounts into one payment, then ask again.");
      return;
    }
    reply(
      m.conversation,
      `Preparing ${payments.length === 1 ? "a payment" : `${payments.length} payments`}: ${payments.map((p) => `${p.amount} ETH to ${p.payee}`).join(", ")}. The policy engine checks it next.`,
    );
    startPayment(api, m.conversation, payments, attack ? { dev_attack: attack } : {});
    return;
  }

  if (m.type === "chat.answer") {
    const p = pending.get(m.question);
    if (!p) return reply(m.conversation, "That question has expired.");
    pending.delete(m.question);
    if (p.payload.document) {
      if (m.option !== "yes") return reply(m.conversation, "Okay, I won't pay that invoice.");
      submit(api, p.conversation, { payer: WALLETS[0], ...p.payload.document });
      return;
    }
    const wallet = WALLETS.find((w) => w.replace(/[^A-Za-z0-9_-]/g, "_") === m.option) ?? WALLETS[0];
    submit(api, p.conversation, { payer: wallet, ...p.payload });
    return;
  }

  if (m.type === "chat.attach") {
    const kb = Math.ceil(m.size / 1024);
    if (m.mime !== "text/plain") {
      reply(m.conversation, `Received ${m.name} (${kb} KB). The mock pipeline only reads .txt files; the real pipeline reads PDFs and images.`);
      return;
    }
    const text = Buffer.from(m.data, "base64").toString("utf8");
    const addr = /0x[0-9a-fA-F]{40}/.exec(text)?.[0];
    const amount = /([0-9]+(?:\.[0-9]+)?)\s*ETH/i.exec(text)?.[1];
    if (!addr || !amount) {
      reply(m.conversation, `Read ${m.name}, but found no payment (an address and an ETH amount).`);
      return;
    }
    const question = id("q");
    pending.set(question, { conversation: m.conversation, payload: { document: { payees: [addr], amounts: [amount], untrusted_source: true } } });
    api.send({
      type: "chat.question",
      id: id("p"),
      conversation: m.conversation,
      question,
      text: `${m.name} asks for ${amount} ETH to ${addr}. A changed address in a document is a common fraud trick. Pay it?`,
      options: [
        { id: "yes", label: "YES, PREPARE IT" },
        { id: "no", label: "NO" },
      ],
    });
    return;
  }

  if (m.type === "chat.url") {
    reply(m.conversation, `The mock pipeline doesn't fetch pages. The real pipeline would read ${m.url} as untrusted content.`);
    return;
  }

  if (m.type === "chat.cancel") {
    for (const [q, p] of pending) if (p.conversation === m.conversation) pending.delete(q);
    reply(m.conversation, "Cancelled.");
  }
});

log("pipeline", "waiting for winsol-bridge…");
