/* The wallet and settings overlay: read-only pages from the engine, plus fixed-template actions. */

const readWait = new Map();
let readN = 0;

/** Ask the host for a fixed read. Resolves with the engine's `done`, or a notice saying which stage failed. */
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

function onReadId(m) {
    const f = readWait.get(m.tag);
    if (!f) return;
    readWait.delete(m.tag);
    readWait.set(m.re, f);
    setTimeout(() => {
        if (readWait.delete(m.re)) f({ type: "notice", text: "The wallet host got the request but the engine didn't answer in 20 s." });
    }, 20000);
}

function onReadDone(m) {
    const f = readWait.get(m.re);
    readWait.delete(m.re);
    if (f) f(m.m);
}

const PAGES = [
    ["Wallets", { intent: "status", sections: ["wallets", "settings"] }],
    ["Payees", { intent: "status", sections: ["payees", "caps", "tags"] }],
    ["Activity", { intent: "history", limit: 20 }],
    ["Requests", { intent: "status", sections: ["requests"] }],
    ["Recurring", { intent: "status", sections: ["mandates", "deposits"] }],
    ["Settings", null],
];
const NETS = ["sepolia", "ephemery", "hoodi", "anvil"];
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

function overlayOpen() {
    return !$("menuNav").hidden;
}

function closeOverlay() {
    $("menuNav").hidden = true;
    $("walletBtn").setAttribute("aria-expanded", "false");
    $("settingsBtn").setAttribute("aria-expanded", "false");
}

function openOverlay(name) {
    const entry = PAGES.find((p) => p[0] === name) || PAGES[0];
    if (overlayOpen() && page === entry[0]) return closeOverlay();
    $("menuNav").hidden = false;
    $("walletBtn").setAttribute("aria-expanded", String(entry[0] !== "Settings"));
    $("settingsBtn").setAttribute("aria-expanded", String(entry[0] === "Settings"));
    openPage(entry[0], entry[1]);
}

function skeletonCard() {
    const w = el("div", "actions-box");
    for (const c of ["w40", "w80", "w60"]) w.append(el("span", "skeleton " + c));
    return w;
}

async function openPage(name, req) {
    page = name;
    for (const t of $("tabs").children) t.setAttribute("aria-selected", String(t.textContent === name));
    const body = $("menuBody");
    if (!req) {
        body.replaceChildren(settingsPage());
        return;
    }
    body.replaceChildren(skeletonCard());
    const m = await read(req);
    if (page !== name) return;
    body.replaceChildren();
    if (!m) { body.append(el("div", "note", "Not connected to the wallet. Reload the extension.")); return; }
    if (!m.ok) {
        body.append(m.type === "notice" ? el("div", "banner bad", m.text) : errorCard(m).wrap);
        return;
    }
    const c = name === "Activity" ? historyCard(m.data, "Recent payments") : statusCard(m.data, name);
    body.append(c.wrap);
    const extras = pageExtras(name, m.data);
    if (extras) body.append(extras);
}

/* ---------- actions: the host fills a fixed template; the engine still asks you ---------- */

function doAction(action, args) {
    if (!link) return;
    if (chatBusy()) {
        toastMsg("Finish the open request first, then try again.");
        return;
    }
    link.postMessage({ t: "action", action, args });
    closeOverlay();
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
        const err = el("div", "tries");
        const go = () => {
            const nm = i.value.trim().toLowerCase();
            if (!/^[a-z0-9_-]{1,32}$/.test(nm)) { err.textContent = "1 to 32 letters, digits, - or _ (no spaces)."; return; }
            err.textContent = "";
            doAction("wallet_add", { name: nm });
        };
        i.addEventListener("keydown", (e) => { if (e.key === "Enter") go(); });
        f.append(i, smallBtn("Add", go));
        box.append(f, err, el("div", "note", "You pick the keystore file and type its password in the approval window."));
        return box;
    }
    return null;
}

/* ---------- settings ---------- */

function getTheme() {
    try { return localStorage.getItem("theme") || "auto"; } catch { return "auto"; }
}

function effectiveTheme() {
    const t = getTheme();
    return t === "auto" ? (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light") : t;
}

function applyTheme(t) {
    if (t === "light" || t === "dark") document.documentElement.dataset.theme = t;
    else delete document.documentElement.dataset.theme;
    try { localStorage.setItem("theme", t); } catch { /* private window */ }
    const useEl = $("themeBtn").querySelector("use");
    if (useEl) useEl.setAttribute("href", effectiveTheme() === "dark" ? "#sun" : "#moon");
}

function settingsPage() {
    const wrap = el("div");
    wrap.style.display = "contents";

    const theme = actionBox("Appearance");
    const seg = el("div", "seg");
    for (const [v, label] of [["auto", "Auto"], ["light", "Light"], ["dark", "Dark"]]) {
        const b = el("button", "", label);
        b.type = "button";
        b.setAttribute("aria-pressed", String(getTheme() === v));
        b.onclick = () => { applyTheme(v); for (const x of seg.children) x.setAttribute("aria-pressed", String(x === b)); };
        seg.append(b);
    }
    theme.append(seg);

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

    const data = actionBox("Your conversations");
    data.append(el("div", "line", "Conversations are saved in this browser profile only. They hold what you saw in the chat, never passwords or file contents."));
    const clear = el("button", "btn danger", "Delete all conversations");
    clear.type = "button";
    clear.onclick = async () => {
        const ok = await confirmDialog({ title: "Delete all conversations?", body: "Every chat in this browser will be removed. This can't be undone. Payments you already made are not affected.", confirm: "Delete all", danger: true });
        if (ok && link) { link.postMessage({ t: "s_clear_all" }); closeOverlay(); }
    };
    const act = el("div", "actions");
    act.append(clear);
    data.append(act);

    wrap.append(theme, priv, sec, data);
    return wrap;
}

buildTabs();
