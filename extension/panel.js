const WS_URL = "ws://127.0.0.1:8787";
const HOST = "com.ef.wallet";
const GROQ_MODEL = "openai/gpt-oss-120b";

let link = null;
let linkKind = "";
let n = 0;
let readyPayers = [];
let readsOn = false;
let directory = { payers: [], payees: [] };
const ctxIds = new Set();
const waiters = new Map();

const $ = (id) => document.getElementById(id);
const out = $("out");
const box = $("box");
const modal = $("modal");

const nid = (p = "x") => p + ++n;

function log(cls, text) {
    const d = document.createElement("div");
    d.className = cls;
    d.textContent = text;
    out.append(d);
    out.scrollTop = out.scrollHeight;
}

function send(obj) {
    if (!link) {
        log("err", "not connected");
        return;
    }
    link.send(obj);
}

function opened(kind) {
    linkKind = kind;
    $("status").textContent = `connected (${kind})`;
    send({ type: "hello", id: nid(), version: 1 });
}

function closed(why) {
    link = null;
    linkKind = "";
    $("status").textContent = `disconnected (${why})`;
    closeModal();
    setTimeout(connect, 2000);
}

function connectNative() {
    let port;
    try {
        port = chrome.runtime.connectNative(HOST);
    } catch {
        return false;
    }
    let got = false;
    link = { send: (o) => port.postMessage(o) };
    port.onMessage.addListener((m) => {
        got = true;
        handle(m);
    });
    port.onDisconnect.addListener(() => {
        const why = chrome.runtime.lastError?.message || "closed";
        if (got) {
            closed(why);
        } else {
            link = null;
            connectWs(why);
        }
    });
    opened("native");
    return true;
}

function connectWs(why) {
    const ws = new WebSocket(WS_URL);
    ws.onopen = () => {
        link = { send: (o) => ws.send(JSON.stringify(o)) };
        opened("bridge");
    };
    ws.onclose = () => closed(why ? `native: ${why}; bridge not running` : "bridge not running");
    ws.onmessage = (e) => {
        let m;
        try { m = JSON.parse(e.data); } catch { return; }
        handle(m);
    };
}

function connect() {
    if (!connectNative()) connectWs("");
}

function refreshDirectory() {
    if (!readsOn || !link) return;
    const id = nid("d");
    ctxIds.add(id);
    send({ type: "query", id, query: { what: "directory" } });
}

function handle(m) {
    if (m.type === "ready") {
        readyPayers = m.payers || [];
        readsOn = !!m.pipeline_reads;
        $("status").textContent =
            `${m.network} (${m.chain_id}) via ${m.rpc} · wallets: ${readyPayers.join(", ") || "none"} · reads ${readsOn ? "on" : "off"}`;
        refreshDirectory();
    } else if (m.type === "prompt") {
        showPrompt(m);
    } else if (m.type === "llm_result") {
        const w = waiters.get(m.re);
        if (w) {
            waiters.delete(m.re);
            w(m);
        }
    } else if (m.type === "done") {
        if (ctxIds.delete(m.re)) {
            if (m.ok && m.data) directory = m.data;
            return;
        }
        closeModal();
        log(m.ok ? "ok" : "err", `${m.message || m.code} (${m.code})`);
        if (m.data !== null && m.data !== undefined && JSON.stringify(m.data) !== "{}") {
            log("note", JSON.stringify(m.data, null, 2));
        }
        refreshDirectory();
    }
}

/* ---------- natural-language input (Groq, structured output) ---------- */

const SCHEMA = {
    type: "object",
    properties: {
        kind: { type: "string", enum: ["pay", "chat", "unsupported"] },
        reply: { type: "string" },
        payer: { type: "string" },
        payees: { type: "array", items: { type: "string" } },
        amounts: { type: "array", items: { type: "string" } },
        tags: { type: "array", items: { type: "string" } },
    },
    required: ["kind", "reply", "payer", "payees", "amounts", "tags"],
    additionalProperties: false,
};

const history = [];
const HISTORY_MAX = 10;

function systemPrompt() {
    const payers = (directory.payers || []).map((p) => p.name);
    const wallets = payers.length ? payers : readyPayers;
    const payees = (directory.payees || []).map((p) => p.name);
    return [
        "You are the assistant in the side panel of a crypto wallet. Reply with JSON only and always fill every field.",
        'kind "chat": greetings, small talk, questions about the wallet or about what you can do, or anything that needs no wallet action. Put a friendly answer of one to three sentences in reply. Leave payer as an empty string and payees, amounts and tags as empty arrays.',
        'kind "pay": the user wants to send ETH. payer: one of the wallet names (use the first if the user names none). payees: saved payee names or 0x addresses exactly as the user wrote them. amounts: the ETH amount for each payee as a plain decimal string such as "0.01", in the same order and length as payees. tags: one short lowercase tag per payee in the same order, or an empty string when the user gave none. reply: one short sentence saying what you are about to send, and that the approval card needs their OK.',
        'kind "unsupported": the user wants a wallet action you cannot do yet (swaps, other tokens, recurring payments, changing settings), or a payment is missing a payee or an amount. In reply say what is missing or that it is not supported yet, and what you can do instead. Leave payer as an empty string and payees, amounts and tags as empty arrays.',
        "What you can do today: send ETH payments to saved payees or to 0x addresses. You cannot see balances, history, caps or tags: if asked, tell the user to use the buttons above the log.",
        "Never invent an address, a payee, an amount or any wallet data.",
        `Facts about yourself that you may state: you are an AI assistant running on the model ${GROQ_MODEL} through Groq's API. You know nothing else about yourself (who trained you, how you work inside, what data you saw). If asked, say you don't know. Never claim to be a different model or from a different company, and never guess.`,
        "Never state facts you were not given here. If you are unsure, say you do not know.",
        "Even when you do not know the answer, reply with the JSON object described above, never plain text.",
        `Wallets: ${wallets.join(", ") || "(none)"}`,
        `Saved payees: ${payees.join(", ") || "(none)"}`,
    ].join("\n");
}

function askLlm(text) {
    return new Promise((resolve) => {
        const id = nid("l");
        const timer = setTimeout(() => {
            waiters.delete(id);
            resolve({ ok: false, error: "the model took too long" });
        }, 45000);
        waiters.set(id, (m) => {
            clearTimeout(timer);
            resolve(m);
        });
        send({
            _llm: 1,
            id,
            body: {
                model: GROQ_MODEL,
                temperature: 0.2,
                messages: [
                    { role: "system", content: systemPrompt() },
                    ...history,
                    { role: "user", content: text },
                ],
                response_format: {
                    type: "json_schema",
                    json_schema: { name: "wallet_request", strict: true, schema: SCHEMA },
                },
            },
        });
    });
}

function say(text) {
    log("note", "wallet: " + text);
}

async function runAsk() {
    const text = $("ask").value.trim();
    if (!text) return;
    if (linkKind !== "native") {
        log("err", "plain-words input needs the native host (not the WebSocket bridge)");
        return;
    }
    $("askBtn").disabled = true;
    log("note", "you: " + text);
    $("ask").value = "";
    try {
        let r = await askLlm(text);
        if (!r.ok && r.status === 400 && r.body?.error?.code === "json_validate_failed") {
            r = await askLlm(text);
        }
        if (!r.ok && r.status === 400 && r.body?.error?.code === "json_validate_failed") {
            say("Sorry, I couldn't answer that one. Try asking about a payment.");
            return;
        }
        if (!r.ok) {
            log("err", r.error || `Groq error ${r.status}: ${String(JSON.stringify(r.body)).slice(0, 300)}`);
            return;
        }
        let o;
        try {
            o = JSON.parse(r.body.choices[0].message.content);
        } catch {
            log("err", "the model returned output I could not read");
            return;
        }
        history.push({ role: "user", content: text });
        history.push({ role: "assistant", content: o.reply || "(sent a payment request)" });
        while (history.length > HISTORY_MAX) history.shift();

        if (o.kind === "chat") {
            say(o.reply || "Hi! Tell me who to pay and how much.");
            return;
        }
        if (o.kind !== "pay") {
            say(o.reply || "I can't do that yet.");
            return;
        }
        if (!o.payees.length || o.payees.length !== o.amounts.length) {
            log("err", "the model's payment request was incomplete");
            return;
        }
        const request = {
            intent: "pay",
            payer: o.payer || readyPayers[0] || "",
            payees: o.payees,
            amounts: o.amounts,
        };
        if (o.tags.length === o.payees.length && o.tags.every((t) => t)) request.tags = o.tags;
        if (o.reply) say(o.reply);
        log("note", "pipeline output: " + JSON.stringify(request));
        request.requested_at = Math.floor(Date.now() / 1000);
        request.meta = { "102": "typed", "105": text.slice(0, 2000) };
        send({ type: "submit", id: nid(), request });
    } finally {
        $("askBtn").disabled = false;
    }
}

$("askBtn").onclick = runAsk;
$("ask").addEventListener("keydown", (e) => {
    if (e.key === "Enter") runAsk();
});

/* ---------- prompts from the engine ---------- */

function closeModal() {
    box.replaceChildren();
    modal.classList.remove("open");
}

function el(tag, text, cls) {
    const e = document.createElement(tag);
    if (text !== undefined) e.textContent = text;
    if (cls) e.className = cls;
    return e;
}

function line(text, cls) {
    return el("div", text, "line" + (cls ? " " + cls : ""));
}

function answer(m, a) {
    send({ type: "answer", id: nid("a"), re: m.id, answer: a });
    closeModal();
}

function button(label, fn) {
    const b = el("button", label);
    b.onclick = fn;
    return b;
}

function passwordInput() {
    const i = document.createElement("input");
    i.type = "password";
    i.autocomplete = "off";
    return i;
}

function cardLines(c) {
    const l = [
        `Network  ${c.network} (chain ${c.chain_id})`,
        `From     ${c.payer_name}  ${c.payer_address}`,
        `Balance  ${c.balance_eth} ETH`,
    ];
    for (const p of c.payments || []) {
        const who = p.payee_name
            ? `${p.payee_name} (${p.saved ? "saved" : "NOT SAVED"})`
            : "a new address (NOT SAVED)";
        l.push("");
        l.push(`To       ${who}`);
        l.push(`         ${p.payee_address}`);
        l.push(`Amount   ${p.amount_eth} ETH`);
        l.push(`Caps     per payment ${p.tx_cap_eth ?? "none"} · weekly ${p.weekly_cap_eth ?? "none"} · this week ${p.week_total_eth} ETH`);
        if (p.over_cap) l.push("OVER CAP: allowed with the policy password");
        l.push(`Tag      ${p.tag}${p.tag_is_new ? " (new)" : ""} [${p.tag_source}]${p.suggested_tag ? " · suggested: " + p.suggested_tag : ""}`);
    }
    l.push("");
    for (const nt of c.notes || []) l.push(`How      ${nt}`);
    for (const f of c.files || []) l.push(`File     ${f}`);
    l.push(`Total    ${c.total_eth} ETH + gas up to ${c.max_fee_eth} ETH`);
    return l;
}

function showPrompt(m) {
    const p = m.prompt;
    box.replaceChildren();
    const tries = p.wrong_tries > 0 ? line(`Wrong password (${p.wrong_tries}/3).`, "bad") : null;

    if (p.kind === "approve") {
        box.append(el("h3", "Approve payment"));
        for (const t of cardLines(p.card)) box.append(line(t, t.startsWith("OVER CAP") ? "bad" : ""));
        if (tries) box.append(tries);
        box.append(line(`Keystore password for ${p.card.payer_name}:`));
        const i = passwordInput();
        box.append(i);
        box.append(button("Approve and sign", () => {
            const secret = i.value;
            i.value = "";
            answer(m, { kind: "secret", secret });
        }));
        box.append(button("Decline", () => answer(m, { kind: "cancel" })));
    } else if (p.kind === "password" || p.kind === "keystore_password") {
        box.append(el("h3", p.kind === "password" ? "Policy password" : "Add wallet"));
        if (p.kind === "password") {
            box.append(line(`The policy password is needed: ${p.reason}.`));
            for (const d of p.details || []) box.append(line("  " + d));
        } else {
            box.append(line(`Keystore password of "${p.wallet}":`));
        }
        if (tries) box.append(tries);
        const i = passwordInput();
        box.append(i);
        box.append(button("Send", () => {
            const secret = i.value;
            i.value = "";
            answer(m, { kind: "secret", secret });
        }));
        box.append(button("Cancel", () => answer(m, { kind: "cancel" })));
    } else if (p.kind === "new_password") {
        box.append(el("h3", "Choose the policy password"));
        box.append(line("At least 8 characters. Nobody can recover it for you."));
        const a = passwordInput();
        const b = passwordInput();
        const note = line("", "bad");
        box.append(a, b, note);
        box.append(button("Send", () => {
            if (a.value.length < 8) { note.textContent = "Use at least 8 characters."; return; }
            if (a.value !== b.value) { note.textContent = "They didn't match."; return; }
            const secret = a.value;
            a.value = b.value = "";
            answer(m, { kind: "secret", secret });
        }));
        box.append(button("Cancel", () => answer(m, { kind: "cancel" })));
    } else if (p.kind === "confirm") {
        box.append(el("h3", "Confirm"));
        for (const l of p.lines || []) {
            box.append(line(`• ${l.text}${l.needs_password ? "  [needs policy password]" : ""}`));
        }
        box.append(button("Yes", () => answer(m, { kind: "yes" })));
        box.append(button("No", () => answer(m, { kind: "no" })));
        box.append(button("Stop", () => answer(m, { kind: "cancel" })));
    } else if (p.kind === "stuck") {
        box.append(el("h3", "Payment stuck"));
        for (const l of p.lines || []) box.append(line(`• ${l}`));
        for (const c of p.choices || []) {
            box.append(button(c, () => answer(m, { kind: "choice", choice: c })));
        }
        box.append(button("Stop watching", () => answer(m, { kind: "cancel" })));
    } else {
        box.append(line(`Unsupported prompt: ${p.kind}`, "bad"));
        box.append(button("Cancel", () => answer(m, { kind: "cancel" })));
    }
    modal.classList.add("open");
}

/* ---------- buttons ---------- */

document.querySelectorAll("button[data-what]").forEach((b) => {
    b.onclick = () => {
        const what = b.dataset.what;
        const query = what === "log" ? { what, limit: 10 } : { what };
        send({ type: "query", id: nid(), query });
    };
});

$("submit").onclick = () => {
    let request;
    try { request = JSON.parse($("req").value); } catch (e) { log("err", "invalid JSON: " + e.message); return; }
    request.requested_at = Math.floor(Date.now() / 1000);
    send({ type: "submit", id: nid(), request });
};

connect();