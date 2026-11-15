const WS_URL = "ws://127.0.0.1:8787";
const HOST = "com.ef.wallet";
let link = null;
let n = 0;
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
    $("status").textContent = `connected (${kind})`;
    send({ type: "hello", id: nid(), version: 1 });
}

function closed(why) {
    link = null;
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

function handle(m) {
    if (m.type === "ready") {
        $("status").textContent =
            `${m.network} (${m.chain_id}) via ${m.rpc} · wallets: ${(m.payers || []).join(", ") || "none"} · reads ${m.pipeline_reads ? "on" : "off"}`;
    } else if (m.type === "prompt") {
        showPrompt(m);
    } else if (m.type === "done") {
        closeModal();
        log(m.ok ? "ok" : "err", `${m.message || m.code} (${m.code})`);
        if (m.data !== null && m.data !== undefined && JSON.stringify(m.data) !== "{}") {
            log("note", JSON.stringify(m.data, null, 2));
        }
    }
}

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