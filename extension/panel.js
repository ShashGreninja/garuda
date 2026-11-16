/* Side panel: draws the thread from events the service worker sends. It never builds an engine request,
   never sees a password and never calls a model. It sends plain text, and asks to see an open approval. */

const $ = (id) => document.getElementById(id);
const thread = $("thread");
let link = null;
let state = { conn: "connecting", ready: null, prompt: null };
const shows = new Map();
const promptCards = new Map();
const readWait = new Map();
let readN = 0;

/** Ask the host for a fixed read. Resolves with the engine's `done`, or a notice if it was refused. */
function read(req) {
    return new Promise((resolve) => {
        if (!link) return resolve(null);
        const tag = "t" + ++readN;
        readWait.set(tag, resolve);
        link.postMessage({ t: "read", id: tag, ...req });
        setTimeout(() => {
            if (readWait.delete(tag)) resolve({ type: "notice", text: "The panel's request never reached the wallet host (no acknowledgement in 15 s)." });
        }, 15000);
    });
}

/* ---------- connection to the worker ---------- */

function connectWorker() {
    link = chrome.runtime.connect({ name: "panel" });
    link.onMessage.addListener((m) => {
        if (m.k === "snap") {
            state = m.state;
            thread.replaceChildren();
            shows.clear();
            promptCards.clear();
            for (const ev of m.events) apply(ev, true);
            // A card whose request is no longer open (the connection ended) must not offer Review.
            for (const re of [...promptCards.keys()]) {
                if (!state.prompt || state.prompt.re !== re) settlePromptCard(re, "ended");
            }
            renderState();
            scrollDown();
        } else if (m.k === "state") {
            state = m.state;
            renderState();
        } else if (m.k === "readid") {
            const f = readWait.get(m.tag);
            if (f) {
                readWait.delete(m.tag);
                readWait.set(m.re, f);
                setTimeout(() => {
                    if (readWait.delete(m.re)) f({ type: "notice", text: "The wallet host got the request but the engine didn't answer in 20 s." });
                }, 20000);
            }
        } else if (m.k === "read") {
            const f = readWait.get(m.re);
            readWait.delete(m.re);
            if (f) f(m.m);
        } else if (m.k === "event") {
            apply(m.ev, false);
            scrollDown();
        }
    });
    link.onDisconnect.addListener(() => {
        link = null;
        state = { ...state, conn: "down" };
        renderState();
        setTimeout(connectWorker, 1000);
    });
}

function say(text, files) {
    if (!link) return;
    const m = { t: "user_text", text };
    if (files && files.length) m.files = files.map((f) => ({ filename: f.filename, content: f.content }));
    link.postMessage(m);
}

/* ---------- attached documents: kept in memory until you send, then held by the host for that one request ---------- */

const MAX_FILES = 8;
const MAX_TOTAL = 600 * 1024;
let attached = [];

function cleanName(n) {
    let s = String(n).replace(/[^A-Za-z0-9 ._-]/g, "_").replace(/^\.+/, "");
    if (!s) s = "document";
    if (s.length > 64) {
        const dot = s.lastIndexOf(".");
        const ext = dot > 0 ? s.slice(dot, dot + 12) : "";
        s = s.slice(0, 64 - ext.length) + ext;
    }
    return s;
}

async function toBase64(file) {
    const buf = new Uint8Array(await file.arrayBuffer());
    let bin = "";
    for (let i = 0; i < buf.length; i += 0x8000) bin += String.fromCharCode.apply(null, buf.subarray(i, i + 0x8000));
    return btoa(bin);
}

function fileNote(text) {
    thread.append(el("div", "msg note", text));
    scrollDown();
}

function renderFiles() {
    const box = $("files");
    box.replaceChildren();
    box.hidden = !attached.length;
    attached.forEach((f, i) => {
        const c = el("span", "file-chip");
        c.append(el("span", "file-name", f.filename), el("span", "file-size", `${Math.max(1, Math.round(f.size / 1024))} KB`));
        const x = el("button", "file-x", "×");
        x.type = "button";
        x.setAttribute("aria-label", `Remove ${f.filename}`);
        x.onclick = () => { attached.splice(i, 1); renderFiles(); };
        c.append(x);
        box.append(c);
    });
}

async function addFiles(list) {
    for (const file of list) {
        const total = attached.reduce((n, f) => n + f.size, 0);
        if (attached.length >= MAX_FILES) { fileNote("You can attach up to 8 documents."); break; }
        if (!file.size) { fileNote(`${file.name} is empty, so I left it out.`); continue; }
        if (total + file.size > MAX_TOTAL) { fileNote(`${file.name} would take the documents over 600 KB, so I left it out.`); continue; }
        attached.push({ filename: cleanName(file.name), content: await toBase64(file), size: file.size });
    }
    renderFiles();
}

$("attachBtn").onclick = () => $("file").click();
$("file").addEventListener("change", async () => {
    await addFiles([...$("file").files]);
    $("file").value = "";
});

/* ---------- header, banner, strip ---------- */

function renderState() {
    const up = state.conn === "up";
    $("connText").textContent = up ? (state.ready ? "Connected" : "Connecting") : state.conn === "down" ? "Disconnected" : "Connecting";
    $("conn").classList.toggle("ok", up && !!state.ready);
    $("conn").title = state.why || "";
    const r = state.ready;
    const net = $("net");
    net.hidden = !r;
    if (r) {
        net.textContent = `${r.network} · testnet`;
        net.title = `chain ${r.chain_id}, provider ${r.rpc}`;
    }
    const strip = $("strip");
    strip.replaceChildren();
    if (r) {
        strip.append(el("span", "pill", `wallets: ${(r.payers || []).join(", ") || "none"}`));
        strip.append(el("span", "pill", r.password_set ? "policy password set" : "no policy password"));
        strip.append(el("span", "pill", `reads ${r.pipeline_reads ? "on" : "off"}`));
    }
    if (r && !state.prompt) loadBalance();
    const down = $("down");
    down.hidden = up && !!r;
    if (!down.hidden) {
        const why = state.why ? ` (${state.why})` : "";
        down.textContent = state.conn === "connecting"
            ? "Connecting to your wallet…"
            : `Can't reach your wallet${why}. Start the engine (bash scripts/demo.sh in WSL), then reload the extension. The host's log is /tmp/wallet-host.log in WSL.`;
    }
    const busy = !up || !r || !!state.thinking || !!state.open || !!state.prompt;
    $("send").disabled = busy;
    $("attachBtn").disabled = busy;
    for (const c of $("chips").children) c.disabled = busy;
    $("ask").placeholder = state.prompt ? "Answer the open approval first" : state.thinking || state.open ? "Working on it…" : "Pay rahul 0.01 for rent";
    syncTyping();
    const needs = $("needs");
    needs.hidden = !state.prompt;
    document.body.dataset.state = state.prompt ? "approval" : "idle";
    if (state.prompt) $("needsText").textContent = "Something is waiting for you";
}

const typingEl = (() => {
    const w = el("div", "msg assistant-wrap");
    const b = el("div", "assistant typing");
    b.setAttribute("aria-label", "The assistant is working");
    b.append(el("i"), el("i"), el("i"));
    w.append(b);
    return w;
})();

function syncTyping() {
    if (state.thinking) thread.append(typingEl);
    else typingEl.remove();
}

function scrollDown() {
    window.scrollTo({ top: document.body.scrollHeight });
}

/* ---------- thread ---------- */

function apply(ev, replay) {
    $("hero").classList.add("compact");
    typingEl.remove();
    if (ev.t === "user") {
        const w = el("div", "msg user-wrap");
        const u = el("div", "user", ev.text);
        if (ev.files && ev.files.length) u.append(el("div", "user-files", "Attached: " + ev.files.join(", ")));
        w.append(el("div", "name", "You"), u);
        thread.append(w);
    } else if (ev.t === "host") {
        host(ev.m, replay);
    }
    if (!replay) syncTyping();
}

function host(m, replay) {
    if (m.type === "assistant") {
        const w = el("div", "msg assistant-wrap");
        w.append(el("div", "name", "Assistant"), el("div", "assistant", m.text));
        thread.append(w);
    } else if (m.type === "notice") {
        thread.append(el("div", "msg note", m.text));
    } else if (m.type === "submitted") {
        shows.set(m.id, m.show || "");
    } else if (m.type === "prompt") {
        addPromptCard(m);
    } else if (m.type === "done") {
        addDone(m);
    }
}

function reviewButton() {
    const b = el("button", "btn primary", "Review and answer");
    b.type = "button";
    b.onclick = () => link && link.postMessage({ t: "review" });
    return b;
}

function addPromptCard(m) {
    const p = m.prompt;
    let title = "Needs your answer";
    let c;
    if (p.kind === "approve") {
        const card = p.card;
        title = "Payment to approve";
        c = engineCard(title, chip("Waiting", "pending"));
        c.body.append(el("div", "big", `${card.total_eth} ETH`));
        for (const pay of card.payments || []) {
            const who = pay.payee_name ? `${pay.payee_name}` : "a new address";
            const v = el("span");
            v.append(document.createTextNode(who + " "), chip(pay.saved ? "saved" : "NOT SAVED", pay.saved ? "ok" : "bad"));
            c.body.append(row("To", v), row("Address", short(pay.payee_address), true), row("Amount", `${pay.amount_eth} ETH`));
            if (pay.over_cap) c.body.append(el("div", "banner bad", "Over a cap: needs the policy password."));
        }
        c.body.append(row("From", card.payer_name), row("Gas up to", `${card.max_fee_eth} ETH`, true));
    } else {
        const titles = {
            confirm: "Please confirm",
            password: "Policy password needed",
            keystore_password: "Add wallet: password needed",
            keystore_file: "Add wallet: choose the file",
            new_password: "Choose a policy password",
            stuck: "A payment is stuck",
        };
        c = engineCard(titles[p.kind] || title, chip("Waiting", "pending"));
        for (const l of p.lines || []) c.body.append(el("div", "line", typeof l === "string" ? l : l.text));
        if (p.kind === "password" && p.reason) c.body.append(el("div", "line", p.reason));
    }
    const actions = el("div", "actions");
    actions.append(reviewButton());
    c.body.append(actions);
    promptCards.set(m.re, c.head.lastChild);
    thread.append(c.wrap);
}

function settlePromptCard(re, code) {
    const chipEl = promptCards.get(re);
    if (!chipEl) return;
    chipEl.className = "chip-s " + (code === "ok" ? "ok" : "bad");
    chipEl.textContent = code === "ok" ? "Done" : code === "declined" ? "Declined" : "Ended";
    const card = chipEl.closest(".card");
    const actions = card && card.querySelector(".actions");
    if (actions) actions.remove();
    promptCards.delete(re);
}

/* ---------- results ---------- */

function addDone(m) {
    settlePromptCard(m.re, m.code);
    const show = shows.get(m.re) || "";
    shows.delete(m.re);
    let c;
    if (m.ok && show === "status") c = statusCard(m.data);
    else if (m.ok && show === "history") c = historyCard(m.data);
    else if (m.ok) c = resultCard(m);
    else c = errorCard(m);
    thread.append(c.wrap);
}

function resultCard(m) {
    const txs = m.data && Array.isArray(m.data.txs) ? m.data.txs : null;
    const c = engineCard(txs ? "Payment result" : "Done", chip("Done", "ok"));
    if (txs && txs.length) {
        for (const t of txs) {
            const line = el("div", "line");
            line.append(statusChip(t.status), document.createTextNode(" " + (t.summary || `Payment to ${short(t.payee_address)}`)));
            c.body.append(line);
            if (t.tx_hash) c.body.append(txRow(t.tx_hash, state.ready && state.ready.network));
        }
    } else {
        c.body.append(el("div", "line", m.message || "Done."));
        const d = m.data;
        if (d && d.uri) c.body.append(row("Payment link", d.uri, true));
        if (d && d.address && d.name) c.body.append(row(d.name, short(d.address), true));
    }
    return c;
}

function errorCard(m) {
    const c = engineCard("Not completed", chip("Refused", "bad"), true);
    c.body.append(el("div", "line", codeWords(m)));
    if (m.message && !(m.code in CODE_WORDS && m.message === m.code)) c.body.append(el("div", "note", m.message));
    c.card.append(el("div", "card-foot", m.code));
    return c;
}

function historyCard(rows) {
    const c = engineCard("History");
    if (!Array.isArray(rows) || !rows.length) {
        c.body.append(el("div", "line", "No payments match."));
        return c;
    }
    const ul = el("ul", "list");
    for (const r of rows) {
        const li = el("li");
        li.append(document.createTextNode(r.summary || `${orDash(r.amountDisplay)} to ${orDash(r.payeeName || r.payeeAddress)}`));
        const when = el("div", "when", fmtWhen(r.occurredUtc) + " · ");
        when.append(statusChip(r.status));
        li.append(when);
        if (r.txHash) li.append(txRow(r.txHash, state.ready && state.ready.network));
        ul.append(li);
    }
    c.body.append(ul);
    return c;
}

function meter(left, cap, used) {
    const m = el("div", "meter");
    const i = el("i");
    const total = Number(cap);
    const u = Number(used);
    const pct = total > 0 && Number.isFinite(u) ? Math.max(0, Math.min(100, (u / total) * 100)) : 0;
    i.style.width = pct + "%";
    if (pct > 85) m.classList.add("warn");
    m.append(i);
    return m;
}

function statusCard(data, title) {
    const c = engineCard(title || "Wallet status");
    if (!data || typeof data !== "object") {
        c.body.append(el("div", "line", "Nothing to show."));
        return c;
    }
    for (const [k, v] of Object.entries(data)) {
        c.body.append(el("div", "sub", k));
        section(c.body, k, v);
    }
    return c;
}

function section(body, k, v) {
    const none = () => body.append(el("div", "line muted", "(none)"));
    if (k === "wallets" && Array.isArray(v)) {
        if (!v.length) return none();
        for (const w of v) body.append(row(w.name, `${orDash(w.balance_eth)} ETH`), row("", short(w.address), true));
    } else if (k === "caps") {
        const list = Array.isArray(v) ? v : v && v.payees;
        if (!Array.isArray(list) || !list.length) return none();
        for (const p of list) {
            body.append(row(p.name, p.weekly_cap_eth ? `${orDash(p.weekly_left_eth)} left of ${p.weekly_cap_eth} ETH` : "no weekly cap"));
            if (p.weekly_cap_eth) body.append(meter(p.weekly_left_eth, p.weekly_cap_eth, p.week_total_eth));
            if (p.tx_cap_eth) body.append(row("per payment", `${p.tx_cap_eth} ETH`));
        }
    } else if (k === "tags" && Array.isArray(v)) {
        if (!v.length) return none();
        for (const t of v) body.append(row(t.tagId, `${orDash(t.txCount)} ${t.txCount === 1 ? "payment" : "payments"}`));
    } else if (k === "payees" && Array.isArray(v)) {
        if (!v.length) return none();
        for (const p of v) body.append(row(p.name, `${short(p.address)}${p.tag ? " · " + p.tag : ""}`, true));
    } else if (k === "requests" && Array.isArray(v)) {
        if (!v.length) return none();
        for (const r of v) {
            const line = el("div", "line");
            line.append(document.createTextNode(`#${r.id} ${orDash(r.counterparty_name || short(r.counterparty_address))}: ${orDash(r.amount_eth)} ETH into ${orDash(r.wallet)} `), statusChip(r.status));
            body.append(line);
        }
    } else if (k === "pending" && Array.isArray(v)) {
        if (!v.length) return none();
        for (const r of v) body.append(el("div", "line", r.summary || `${orDash(r.amountDisplay)} to ${orDash(r.payeeName)}`));
    } else if ((k === "mandates" || k === "deposits") && v && typeof v === "object") {
        const list = Array.isArray(v[k]) ? v[k] : Array.isArray(v) ? v : [];
        if (!list.length) return none();
        for (const x of list) {
            body.append(
                k === "mandates"
                    ? row(`${orDash(x.payee)} #${orDash(x.id)}`, `${orDash(x.amount_eth)} ETH ${orDash(x.every)}, ${orDash(x.status)}`)
                    : row(short(x.payer_address), `${orDash(x.deposit_eth)} ETH deposited, ${orDash(x.owed_eth)} owed`)
            );
            for (const w of x.warnings || []) body.append(el("div", "note", w));
        }
    } else if (v && typeof v === "object" && !Array.isArray(v)) {
        for (const [a, b] of Object.entries(v)) body.append(row(a, typeof b === "object" ? "…" : b));
    } else if (Array.isArray(v)) {
        body.append(el("div", "line", `${v.length} entries`));
    } else {
        body.append(el("div", "line", orDash(v)));
    }
}

/* ---------- composer ---------- */

const CHIPS = [
    ["Pay someone", { fill: "Pay " }],
    ["Balance and caps", { send: "Show my wallet balances and how much I can still pay each payee this week" }],
    ["History", { send: "Show my last 10 payments" }],
    ["Request money", { fill: "Ask  to pay me  ETH" }],
    ["Add payee", { fill: "Add payee  with address " }],
];

for (const [label, act] of CHIPS) {
    const b = el("button", "chip", label);
    b.type = "button";
    b.onclick = () => {
        if (act.send) {
            say(act.send);
        } else {
            $("ask").value = act.fill;
            $("ask").focus();
        }
    };
    $("chips").append(b);
}

$("form").addEventListener("submit", (e) => {
    e.preventDefault();
    const text = $("ask").value.trim();
    if ($("send").disabled) return;
    if (!text && attached.length) {
        fileNote('Say what the document is for, for example "pay rahul 0.01 for this invoice".');
        return;
    }
    if (!text) return;
    $("ask").value = "";
    say(text, attached);
    attached = [];
    renderFiles();
});

$("review").onclick = () => link && link.postMessage({ t: "review" });

connectWorker();


/* ---------- balance strip ---------- */

let balanceFor = null;
async function loadBalance() {
    const key = state.ready && `${state.ready.network}:${(state.ready.payers || []).join(",")}`;
    if (!key || balanceFor === key) return;
    balanceFor = key;
    const m = await read({ intent: "status", sections: ["wallets"] });
    if (!m || !m.ok || !m.data || !Array.isArray(m.data.wallets)) { balanceFor = null; return; }
    for (const p of document.querySelectorAll(".bal-pill")) p.remove();
    for (const w of m.data.wallets) {
        const b = el("span", "pill bal-pill", `${w.name}: ${orDash(w.balance_eth)} ETH`);
        $("strip").prepend(b);
    }
}

/* ---------- menu pages ---------- */

const PAGES = [
    ["Wallets", { intent: "status", sections: ["wallets", "settings"] }],
    ["Payees", { intent: "status", sections: ["payees", "caps", "tags"] }],
    ["Activity", { intent: "history", limit: 20 }],
    ["Requests", { intent: "status", sections: ["requests"] }],
    ["Recurring", { intent: "status", sections: ["mandates", "deposits"] }],
    ["Settings", null],
];
let page = null;

function buildTabs() {
    for (const [name, req] of PAGES) {
        const t = el("button", "tab", name);
        t.type = "button";
        t.setAttribute("role", "tab");
        t.onclick = () => openPage(name, req);
        $("tabs").append(t);
    }
}

async function openPage(name, req) {
    page = name;
    for (const t of $("tabs").children) t.setAttribute("aria-selected", String(t.textContent === name));
    const body = $("menuBody");
    if (!req) {
        body.replaceChildren(settingsPage());
        return;
    }
    body.replaceChildren(el("div", "note", "Loading…"));
    const m = await read(req);
    if (page !== name) return;
    body.replaceChildren();
    if (!m) { body.append(el("div", "note", "Not connected to the wallet. Reload the extension.")); return; }
    if (!m.ok) {
        body.append(m.type === "notice" ? el("div", "note", m.text) : errorCard(m).wrap);
        return;
    }
    const c = name === "Activity" ? historyCard(m.data) : statusCard(m.data, name);
    body.append(c.wrap);
    const extras = pageExtras(name, m.data);
    if (extras) body.append(extras);
}

function closeMenu() {
    $("menuNav").hidden = true;
    $("menuBtn").setAttribute("aria-expanded", "false");
}
$("menuClose").onclick = closeMenu;
document.addEventListener("keydown", (e) => { if (e.key === "Escape" && !$("menuNav").hidden) closeMenu(); });

$("menuBtn").onclick = () => {
    const open = $("menuNav").hidden;
    if (!open) return closeMenu();
    $("menuNav").hidden = false;
    $("menuBtn").setAttribute("aria-expanded", String(open));
    if (open && !page) openPage(...PAGES[0]);
    else if (open) openPage(page, PAGES.find((x) => x[0] === page)[1]);
};
buildTabs();


/* ---------- menu actions: the host fills a fixed template; the engine still asks you ---------- */

const NETS = ["sepolia", "ephemery", "hoodi", "anvil"];

function busyNow() {
    return !state.ready || !!state.thinking || !!state.open || !!state.prompt;
}

function doAction(action, args) {
    if (!link) return;
    if (busyNow()) {
        thread.append(el("div", "msg note", "Finish what is open first, then try again."));
        scrollDown();
        return;
    }
    link.postMessage({ t: "action", action, args });
    $("menuNav").hidden = true;
    $("menuBtn").setAttribute("aria-expanded", "false");
}

function smallBtn(label, fn, cls) {
    const b = el("button", "btn sm" + (cls ? " " + cls : ""), label);
    b.type = "button";
    b.onclick = fn;
    return b;
}

function actionBox(title) {
    const box = el("div", "actions-box");
    box.append(el("div", "sub", title));
    return box;
}

function pageExtras(name, data) {
    if (!data || typeof data !== "object") return null;
    if (name === "Requests" && Array.isArray(data.requests)) {
        const open = data.requests.filter((r) => r.status === "pending");
        if (!open.length) return null;
        const box = actionBox("Open requests");
        for (const r of open) {
            const line = el("div", "act-row");
            line.append(el("span", "grow", `#${r.id} ${orDash(r.counterparty_name || short(r.counterparty_address))} · ${orDash(r.amount_eth)} ETH`));
            line.append(smallBtn("Mark paid", () => doAction("request_mark_paid", { id: r.id })), smallBtn("Cancel", () => doAction("request_cancel", { id: r.id }), "danger"));
            box.append(line);
        }
        return box;
    }
    if (name === "Payees" && Array.isArray(data.payees) && data.payees.length) {
        const box = actionBox("Remove a payee");
        for (const pe of data.payees) {
            const line = el("div", "act-row");
            line.append(el("span", "grow", pe.name), smallBtn("Remove", () => doAction("payee_remove", { name: pe.name }), "danger"));
            box.append(line);
        }
        box.append(el("div", "note", "Your wallet asks for the policy password if the payee has a cap."));
        return box;
    }
    if (name === "Wallets") {
        const box = actionBox("Network");
        const row1 = el("div", "chips wrap");
        const cur = state.ready && state.ready.network;
        for (const n of NETS) {
            const b = smallBtn(n, () => doAction("network_use", { network: n }));
            if (n === cur) { b.disabled = true; b.textContent = n + " (current)"; }
            row1.append(b);
        }
        box.append(row1, el("div", "sub", "Add a wallet"));
        const f = el("div", "act-row");
        const i = document.createElement("input");
        i.type = "text";
        i.className = "field-input grow";
        i.placeholder = "wallet name, e.g. work";
        i.maxLength = 32;
        i.setAttribute("aria-label", "New wallet name");
        const go = () => {
            const name = i.value.trim().toLowerCase();
            if (!/^[a-z0-9_-]{1,32}$/.test(name)) { err.textContent = "1 to 32 letters, digits, - or _ (no spaces)."; return; }
            err.textContent = "";
            doAction("wallet_add", { name });
        };
        i.addEventListener("keydown", (e) => { if (e.key === "Enter") go(); });
        f.append(i, smallBtn("Add", go));
        const err = el("div", "tries");
        box.append(f, err, el("div", "note", "You pick the keystore file and type its password in the approval window. Only the name goes through the assistant side."));
        return box;
    }
    return null;
}

/* ---------- settings: privacy, theme, what this panel can and can't do ---------- */

function getTheme() {
    try { return localStorage.getItem("theme") || "auto"; } catch { return "auto"; }
}

function applyTheme(t) {
    if (t === "light" || t === "dark") document.documentElement.dataset.theme = t;
    else delete document.documentElement.dataset.theme;
    try { localStorage.setItem("theme", t); } catch { /* private window */ }
}
applyTheme(getTheme());

function settingsPage() {
    const wrap = el("div");
    const theme = actionBox("Theme");
    const tr = el("div", "chips wrap");
    for (const t of ["auto", "light", "dark"]) {
        const b = smallBtn(t, () => { applyTheme(t); for (const x of tr.children) x.disabled = x.dataset.t === t; });
        b.dataset.t = t;
        b.disabled = getTheme() === t;
        tr.append(b);
    }
    theme.append(tr);

    const priv = actionBox("Privacy");
    priv.append(el("div", "line", "What you type, and your wallet and payee names, are sent to the language model so it can understand you. Balances, history and addresses are not."));
    priv.append(el("div", "line", "Passwords are typed only in the approval window and go straight to your wallet engine. The assistant never sees them."));

    const sec = actionBox("What this panel can and can't do");
    for (const t of [
        "It can ask your wallet to pay, read balances and history, ask people to pay you, and manage payees, tags and wallets.",
        "Every payment still needs your keystore password in the approval window, and your wallet's caps and policy apply.",
        "It can't change your policy password, caps policy, batching or access settings. Those stay in the command line.",
        "Testnets only: " + NETS.join(", ") + ".",
    ]) sec.append(el("div", "line", t));

    wrap.append(theme, priv, sec);
    return wrap;
}

/* keep the open menu page fresh after a result arrives */
const _host = host;
host = function (m, replay) {
    _host(m, replay);
    if (!replay && m.type === "done" && !$("menuNav").hidden && page && page !== "Settings") {
        const pg = PAGES.find((x) => x[0] === page);
        setTimeout(() => pg && openPage(pg[0], pg[1]), 300);
    }
};
