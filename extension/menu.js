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
    if (name === "Payees") {
        const wrap = el("div");
        wrap.style.display = "contents";
        wrap.append(addPayeeBox());
        if (Array.isArray(data.payees) && data.payees.length) wrap.append(capsBox(data.payees), removePayeeBox(data));
        return wrap;
    }
    if (name === "Wallets") return walletsExtras(data);
    if (name === "Recurring") return recurringExtras(data);
    return null;
}

function textInput(placeholder, max) {
    const i = document.createElement("input");
    i.type = "text";
    i.className = "field-input grow";
    i.placeholder = placeholder;
    i.maxLength = max;
    i.setAttribute("aria-label", placeholder);
    return i;
}

const PAYEE_NAME_RE = /^[a-z0-9_-]+( [a-z0-9_-]+)*$/;

/** Add a payee by address. The engine shows what will change and asks you in the approval window. */
function addPayeeBox() {
    const box = actionBox("Add a payee");
    const nm = textInput("name, e.g. rahul", 32);
    const addr = textInput("address, 0x…", 42);
    addr.classList.add("mono");
    const tx = amountInput("per-payment cap, ETH (optional)");
    const wk = amountInput("weekly cap, ETH (optional)");
    const err = el("div", "tries");
    const go = () => {
        const name = nm.value.trim().toLowerCase(), address = addr.value.trim();
        const caps = { tx_cap: tx.value.trim(), weekly_cap: wk.value.trim() };
        if (!name || name.length > 32 || !PAYEE_NAME_RE.test(name)) { err.textContent = "A name is lowercase letters, digits, - or _ (up to 32)."; return; }
        if (!/^0x[0-9a-fA-F]{40}$/.test(address)) { err.textContent = "An address is 0x and 40 hex characters."; return; }
        if ((caps.tx_cap && !ETH_RE.test(caps.tx_cap)) || (caps.weekly_cap && !ETH_RE.test(caps.weekly_cap))) { err.textContent = "Caps are plain amounts such as 0.5."; return; }
        err.textContent = "";
        doAction("payee_add", { name, address, ...caps });
    };
    addr.addEventListener("keydown", (e) => { if (e.key === "Enter") go(); });
    const r1 = el("div", "act-row"); r1.append(nm);
    const r2 = el("div", "act-row"); r2.append(addr);
    const r3 = el("div", "act-row"); r3.append(tx, wk, smallBtn("Add", go));
    box.append(r1, r2, r3, err, el("div", "note", "Check every character of the address. You confirm the change in the approval window."));
    return box;
}

/** Change a payee's caps. Blank leaves a cap as it is; `none` removes it. Loosening one needs the policy password. */
function capsBox(payees) {
    const box = actionBox("Change a payee's caps");
    const sel = document.createElement("select");
    sel.className = "field-input grow";
    sel.setAttribute("aria-label", "Payee");
    for (const pe of payees) { const o = el("option", "", pe.name); o.value = pe.name; sel.append(o); }
    const tx = textInput("per-payment cap, or none", 32);
    const wk = textInput("weekly cap, or none", 32);
    const err = el("div", "tries");
    const ok = (v) => !v || v === "none" || ETH_RE.test(v);
    const go = () => {
        const t = tx.value.trim().toLowerCase(), w = wk.value.trim().toLowerCase();
        if (!t && !w) { err.textContent = "Enter a cap to change."; return; }
        if (!ok(t) || !ok(w)) { err.textContent = "A cap is an amount such as 0.5, or none."; return; }
        err.textContent = "";
        doAction("payee_set_cap", { name: sel.value, tx_cap: t, weekly_cap: w });
    };
    const r1 = el("div", "act-row"); r1.append(sel);
    const r2 = el("div", "act-row"); r2.append(tx, wk, smallBtn("Set", go));
    box.append(r1, r2, err, el("div", "note", "Raising or removing a cap asks for the policy password."));
    return box;
}

function removePayeeBox(data) {
    const box = actionBox("Remove a payee");
    for (const pe of data.payees) {
        const line = el("div", "act-row");
        line.append(el("span", "grow", pe.name), smallBtn("Remove", () => doAction("payee_remove", { name: pe.name }), "danger"));
        box.append(line);
    }
    box.append(el("div", "note", "Your wallet asks for the policy password if the payee has a cap."));
    const tags = (Array.isArray(data.tags) ? data.tags : []).map((t) => (typeof t === "string" ? t : t && t.name)).filter((t) => t && /^[a-z0-9 _-]{1,32}$/.test(t) && t !== "uncategorized");
    if (tags.length) {
        const tb = actionBox("Hide a tag");
        for (const t of tags) {
            const line = el("div", "act-row");
            line.append(el("span", "grow", t), smallBtn("Hide", () => doAction("tag_remove", { name: t }), "danger"));
            tb.append(line);
        }
        tb.append(el("div", "note", "New payments can't use a hidden tag. Past payments keep it. You confirm in the approval window."));
        const w = el("div");
        w.style.display = "contents";
        w.append(box, tb);
        return w;
    }
    return box;
}

function walletsExtras(data) {
    const box = actionBox("Network");
    const row1 = el("div", "chips wrap");
    const cur = state.ready && state.ready.network;
    for (const n of NETS) {
        const b = smallBtn(n, () => doAction("network_use", { network: n }));
        if (n === cur) { b.disabled = true; b.textContent = n + " (current)"; }
        row1.append(b);
    }
    box.append(row1);
    const net = state.ready && Array.isArray(state.ready.networks) ? state.ready.networks.find((x) => x.name === cur) : null;
    if (net && Array.isArray(net.rpcs) && net.rpcs.length > 1) {
        box.append(el("div", "sub", `Provider for ${cur}`));
        const row2 = el("div", "chips wrap");
        for (const p of net.rpcs) {
            const b = smallBtn(p, () => doAction("rpc_use", { network: cur, name: p }));
            if (p === net.rpc) { b.disabled = true; b.textContent = p + " (current)"; }
            row2.append(b);
        }
        box.append(row2);
    }
    const wd = data.settings && typeof data.settings.watchdog === "boolean" ? data.settings.watchdog : null;
    if (wd !== null) {
        box.append(el("div", "sub", "Stuck-payment watchdog"));
        const r = el("div", "act-row");
        r.append(el("span", "grow", wd ? "On: a stuck payment asks what to do" : "Off: stuck payments are not watched"), smallBtn(wd ? "Turn off" : "Turn on", () => doAction("watchdog", { on: !wd }), wd ? "danger" : ""));
        box.append(r);
    }
    box.append(el("div", "sub", "Add a wallet"));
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

/** A decimal ETH amount the host will accept: digits, one optional dot, up to 18 decimals. */
const ETH_RE = /^\d{1,12}(\.\d{1,18})?$/;

/** Mandate controls and per-wallet deposit controls. Each button names an action; the host builds the op
 *  and the engine asks for the keystore password on a card, so nothing here acts on its own. */
function recurringExtras(data) {
    const mandates = Array.isArray(data.mandates) ? data.mandates : [];
    const wallets = [...new Set(mandates.map((x) => x.payer).filter(Boolean))];
    if (!mandates.length && !wallets.length) return null;
    const wrap = el("div");
    wrap.style.display = "contents";

    const live = mandates.filter((x) => x.status === "active" || x.status === "paused");
    if (live.length) {
        const box = actionBox("Schedules");
        for (const x of live) {
            const line = el("div", "act-row");
            line.append(el("span", "grow", `${orDash(x.payer)} → ${orDash(x.payee)} #${x.id} · ${orDash(x.status)}`));
            if (x.status === "active") line.append(smallBtn("Pause", () => doAction("mandate_pause", { payer: x.payer, id: x.id })));
            else line.append(smallBtn("Resume", () => doAction("mandate_resume", { payer: x.payer, id: x.id })));
            line.append(smallBtn("Cancel", async () => {
                const ok = await confirmDialog({ title: `Cancel schedule #${x.id}?`, body: `${orDash(x.payee)} will no longer collect ${orDash(x.amount_eth)} ETH ${orDash(x.every)}. This can't be undone. Your wallet will still ask for your keystore password.`, confirm: "Cancel schedule", danger: true });
                if (ok) doAction("mandate_cancel", { payer: x.payer, id: x.id });
            }, "danger"));
            box.append(line);
        }
        wrap.append(box);
    }

    for (const w of wallets) {
        const box = actionBox(`Deposit and executor: ${w}`);
        const dep = amountInput("deposit, ETH");
        const gas = amountInput("executor gas, ETH");
        const err = el("div", "tries");
        const fund = el("div", "act-row");
        fund.append(dep, gas, smallBtn("Add funds", () => {
            const d = dep.value.trim(), g = gas.value.trim();
            if (!d && !g) { err.textContent = "Enter an amount to add."; return; }
            if ((d && !ETH_RE.test(d)) || (g && !ETH_RE.test(g))) { err.textContent = "Amounts are plain numbers such as 0.5."; return; }
            err.textContent = "";
            doAction("recurring_fund", { payer: w, deposit: d, gas: g });
        }));
        const more = el("div", "act-row");
        more.append(
            smallBtn("Withdraw all", () => doAction("recurring_withdraw", { payer: w, sweep_gas: true })),
            smallBtn("Rotate executor", async () => {
                const ok = await confirmDialog({ title: "Rotate the executor key?", body: `${w}'s executor gets a new key. Your wallet will ask for your keystore password.`, confirm: "Rotate", danger: false });
                if (ok) doAction("recurring_rotate", { payer: w });
            }),
            smallBtn("Revoke all", async () => {
                const ok = await confirmDialog({ title: `Revoke recurring payments for ${w}?`, body: "Every schedule of this wallet is cancelled and its EIP-7702 delegation is removed. This can't be undone. Your wallet will ask for your keystore password.", confirm: "Revoke all", danger: true });
                if (ok) doAction("mandate_revoke", { payer: w });
            }, "danger")
        );
        box.append(fund, err, more, el("div", "note", "Every one of these asks for your keystore password in the approval window."));
        wrap.append(box);
    }
    return wrap;
}

function amountInput(placeholder) {
    const i = document.createElement("input");
    i.type = "text";
    i.inputMode = "decimal";
    i.className = "field-input grow";
    i.placeholder = placeholder;
    i.maxLength = 32;
    i.setAttribute("aria-label", placeholder);
    return i;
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
        "It can pause, resume and cancel recurring payments, and move your recurring deposit. Each asks for your keystore password in the approval window.",
        "It can turn the stuck-payment watchdog on or off and hide a tag. You confirm each one in the approval window.",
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

/** The Wallet and Settings buttons open dropdown panels: show a down arrow, turned up while open. */
for (const id of ["walletBtn", "settingsBtn"]) {
    const b = $(id);
    if (!b) continue;
    b.classList.add("has-chev");
    b.append(icon("chevdown", 11));
}
