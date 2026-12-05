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

const PAGES = ["Payments", "Wallet", "Analytics", "Privacy", "Settings"];
const PAYMENT_PAGES = new Map([
    ["Recurring", { intent: "status", sections: ["wallets", "mandates", "deposits"] }],
    ["Payees", { intent: "status", sections: ["payees", "caps", "tags"] }],
    ["Requests", { intent: "status", sections: ["requests"] }],
]);
const NETS = ["sepolia", "ephemery", "hoodi", "anvil"];
let page = null;
let menuOpener;

function buildTabs(list, names, panel, select) {
    const tabs = names.map(name => {
        const t = el("button", "tab", name);
        t.id = panel.id + "-" + name.toLowerCase().replaceAll(" ", "-");
        t.type = "button";
        t.setAttribute("role", "tab");
        t.setAttribute("aria-controls", panel.id);
        t.onclick = () => select(name);
        list.append(t);
        return t;
    });
    list.onkeydown = event => {
        const index = tabs.indexOf(event.target);
        if (index < 0) return;
        const last = tabs.length - 1;
        const next = { ArrowLeft: index ? index - 1 : last,
            ArrowRight: index === last ? 0 : index + 1, Home: 0, End: last }[event.key];
        if (!Number.isInteger(next)) return;
        event.preventDefault();
        tabs.forEach((tab, i) => { tab.tabIndex = i === next ? 0 : -1; });
        tabs[next].focus();
    };
}

function selectTab(list, panel, name) {
    for (const tab of list.children) {
        const selected = tab.textContent === name;
        tab.setAttribute("aria-selected", String(selected));
        tab.tabIndex = selected ? 0 : -1;
        if (selected) panel.setAttribute("aria-labelledby", tab.id);
    }
}

function overlayOpen() {
    return !$("menuNav").hidden;
}

function closeOverlay() {
    if (!overlayOpen()) return;
    $("menuNav").hidden = true;
    $("menuBody").replaceChildren();
    page = null;
    $("walletBtn").setAttribute("aria-expanded", "false");
    $("settingsBtn").setAttribute("aria-expanded", "false");
    if (!resumeSetup()) menuOpener?.focus();
}

function openOverlay(name, opener = document.activeElement) {
    const help = name === "Help";
    const target = help ? "Settings" : name;
    if (!help && overlayOpen() && page === target && menuOpener === opener) return closeOverlay();
    menuOpener = opener;
    $("menuNav").hidden = false;
    for (const id of ["walletBtn", "settingsBtn"]) {
        $(id).setAttribute("aria-expanded", String($(id) === opener));
    }
    const loaded = openPage(target, help);
    if (!help) Array.from($("tabs").children).find(tab => tab.textContent === target)?.focus();
    return loaded;
}

function skeletonCard() {
    const w = el("div", "actions-box");
    for (const c of ["w40", "w80", "w60"]) w.append(el("span", "skeleton " + c));
    return w;
}

function openPage(name, help = false) {
    page = name;
    const body = $("menuBody");
    selectTab($("tabs"), body, name);
    body.replaceChildren();
    body.scrollTop = 0;
    switch (name) {
        case "Payments": return openPayments(body);
        case "Wallet": return loadMenuRead(body, "Wallets", { intent: "status", sections: ["wallets", "settings"] });
        case "Analytics": {
            const recent = el("div");
            body.append(recent, ...activityTools());
            return loadMenuRead(recent, "Analytics", { intent: "history", limit: 20 });
        }
        case "Privacy": return openPrivacy(body);
        case "Settings": return openSettings(body, help);
    }
}

function openPayments(body) {
    const tabs = el("div", "tabs payment-tabs");
    tabs.setAttribute("role", "tablist");
    tabs.setAttribute("aria-label", "Payment sections");
    const panel = el("div", "payment-content");
    panel.id = "paymentContent";
    panel.setAttribute("role", "tabpanel");
    panel.tabIndex = 0;
    const select = name => {
        selectTab(tabs, panel, name);
        panel.replaceChildren();
        body.scrollTop = 0;
        if (name === "Payment defaults") {
            const defaults = el("div");
            panel.append(defaults);
            return renderPaymentDefaults(defaults);
        }
        return loadMenuRead(panel, name, PAYMENT_PAGES.get(name));
    };
    buildTabs(tabs, [...PAYMENT_PAGES.keys(), "Payment defaults"], panel, select);
    body.append(tabs, panel);
    return select("Recurring");
}

async function loadMenuRead(body, name, req) {
    const loading = skeletonCard();
    body.replaceChildren(loading);
    const m = await read(req);
    if (!$("menuBody").contains(loading)) return;
    body.replaceChildren();
    if (!m) { body.append(el("div", "note", "Not connected to the wallet. Reload the extension.")); return; }
    if (!m.ok) {
        body.append(m.type === "notice" ? el("div", "banner bad", m.text) : errorCard(m).wrap);
        return;
    }
    const c = name === "Analytics" ? historyCard(m.data, "Recent payments") : statusCard(m.data, name);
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

function disclosure(title, ...content) {
    const section = el("details", "menu-section");
    section.append(el("summary", "", title), el("div", "menu-section-content"));
    section.children[1].append(...content);
    return section;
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

function activityTools() {
    const box = el("div");
    const hash = textInput("Transaction hash", 66);
    const result = el("div");
    let generation = 0;
    async function inspect(what) {
        const request = ++generation;
        const query = {what};
        if (what === "tx") {
            query.hash = hash.value.trim();
            if (!/^0x[0-9a-fA-F]{64}$/.test(query.hash)) { result.textContent = "Enter a full transaction hash."; return; }
        }
        result.textContent = "Reading…";
        const m = await read({query});
        if (request !== generation) return;
        if (m?.ok) result.replaceChildren(queryCard(what, m.data).wrap);
        else result.textContent = m?.text || m?.message || "Wallet disconnected.";
    }
    box.append(hash, smallBtn("Inspect transaction", () => inspect("tx")),
        smallBtn("Recent requests", () => inspect("recent")), smallBtn("Engine responses", () => inspect("responses")), result);
    const since = textInput("Since, e.g. 7d or YYYY-MM-DD", 10);
    const payee = textInput("Payee (optional)", 42), tag = textInput("Tag (optional)", 32);
    const format = setupSelect("File format", [["csv","CSV"],["json","JSON"]], "csv");
    const status = el("div", "note");
    const download = smallBtn("Download history", async () => {
        const ext = format.select.value;
        const query = {what:"log", format:ext, limit:1000};
        if (since.value.trim()) query.since = since.value.trim();
        if (payee.value.trim()) query.payee = payee.value.trim();
        if (tag.value.trim()) query.tags = [tag.value.trim()];
        download.disabled = true;
        try {
            const m = await read({query});
            if (!m?.ok) throw Error(m?.message || m?.text || "Wallet disconnected.");
            const d = m.data;
            if (d?.format !== ext || (ext === "csv" ? typeof d.csv !== "string" : !Array.isArray(d.data))) throw Error("Unexpected export response.");
            const content = ext === "csv" ? d.csv : JSON.stringify(d.data, null, 2);
            const url = URL.createObjectURL(new Blob([content], {type:ext === "csv" ? "text/csv" : "application/json"}));
            const a = document.createElement("a");
            a.href = url; a.download = "wallet-history." + ext; a.click();
            setTimeout(() => URL.revokeObjectURL(url), 60000);
            status.textContent = `Download requested for ${d.rows} rows.${d.truncated ? " More rows matched. Narrow the filters to export them." : ""}`;
        } catch (error) { status.textContent = error.message; }
        finally { download.disabled = false; }
    });
    return [disclosure("Inspect activity", box), disclosure("Export history", since, payee, tag, format.wrap, download, status)];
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
    if (NETS.includes(cur)) {
        box.append(el("div", "sub", `Add or remove a provider for ${cur}`));
        const providerName = textInput("Provider name", 32), providerUrl = textInput("Provider URL", 2048);
        providerUrl.type = "password";
        providerUrl.autocomplete = "off";
        const providerError = el("div", "tries");
        box.append(providerName, providerUrl, smallBtn("Add provider", () => {
            const name = providerName.value.trim(), url = providerUrl.value.trim();
            if (!name || !url) { providerError.textContent = "Enter a provider name and URL."; return; }
            providerError.textContent = "";
            providerUrl.value = "";
            doAction("rpc_add", { network: cur, name, url });
        }), smallBtn("Remove provider", () => {
            const name = providerName.value.trim();
            if (!name) { providerError.textContent = "Enter the provider name to remove."; return; }
            providerError.textContent = "";
            doAction("rpc_remove", { network: cur, name });
        }), providerError, el("div", "note", "Adding a provider requires your policy password; the wallet checks that it serves the selected network."));
    }
    const wd = data.settings && typeof data.settings.watchdog === "boolean" ? data.settings.watchdog : null;
    if (wd !== null) {
        box.append(el("div", "sub", "Stuck-payment watchdog"));
        const r = el("div", "act-row");
        r.append(el("span", "grow", wd ? "On: a stuck payment asks what to do" : "Off: stuck payments are not watched"), smallBtn(wd ? "Turn off" : "Turn on", () => doAction("watchdog", { on: !wd }), wd ? "danger" : ""));
        box.append(r);
    }
    box.append(el("div", "sub", "Speed-up fee limit"));
    const limitRow = el("div", "chips wrap");
    const currentLimit = data.settings && data.settings.speedup_limit;
    for (const limit of ["economy", "normal", "express"]) {
        const b = smallBtn(limit, () => doAction("speedup_limit", { limit }));
        if (limit === currentLimit) { b.disabled = true; b.textContent += " (current)"; }
        limitRow.append(b);
    }
    box.append(limitRow, el("div", "note", "The wallet confirms changes; raising the limit requires the policy password."));
    // Who may be paid without a step (policy engine D206) and how long a new payee waits (D207).
    box.append(el("div", "sub", "Unsaved addresses"));
    const ruleRow = el("div", "chips wrap");
    const currentRule = data.settings && data.settings.unsaved_payees;
    for (const [rule, label] of [["allow", "allow"], ["password", "need password"], ["block", "block"]]) {
        const b = smallBtn(label, () => doAction("unsaved_payees", { rule }));
        if (rule === currentRule) { b.disabled = true; b.textContent += " (current)"; }
        ruleRow.append(b);
    }
    box.append(ruleRow, el("div", "note", "Block pays saved payees only. Moving towards allow requires the policy password."));
    box.append(el("div", "sub", "New-payee cool-off"));
    const coolRow = el("div", "chips wrap");
    const currentCool = data.settings && data.settings.payee_cooloff_hours;
    for (const hours of [0, 1, 24, 168]) {
        const b = smallBtn(hours ? `${hours} h` : "off", () => doAction("payee_cooloff", { hours }));
        if (hours === currentCool) { b.disabled = true; b.textContent += " (current)"; }
        coolRow.append(b);
    }
    box.append(coolRow, el("div", "note", "Paying a payee saved more recently needs the policy password. Shortening it requires the policy password."));
    if (state.ready && typeof state.ready.pipeline_reads === "boolean") {
        const enabled = state.ready.pipeline_reads;
        box.append(el("div", "sub", "Pipeline read permissions"));
        const row = el("div", "act-row");
        row.append(el("span", "grow", enabled ? "Reads allowed" : "Reads denied"),
            smallBtn(enabled ? "Deny reads" : "Allow reads", () => doAction(enabled ? "pipeline_deny" : "pipeline_allow", {})));
        box.append(row, el("div", "note", "Availability depends on the engine access mode. The wallet confirms this change."));
    }
    box.append(el("div", "sub", "Pending transaction"));
    const hashRow = el("div", "act-row"), hash = textInput("transaction hash, 0x…", 66), hashError = el("div", "tries");
    const txAction = (action) => {
        const value = hash.value.trim();
        if (!/^0x[0-9a-fA-F]{64}$/.test(value)) { hashError.textContent = "Enter a transaction hash with 64 hexadecimal digits."; return; }
        hashError.textContent = "";
        doAction(action, { hash: value });
    };
    hashRow.append(hash, smallBtn("Speed up", () => txAction("speed_up")), smallBtn("Cancel", () => txAction("cancel"), "danger"));
    box.append(hashRow, hashError, el("div", "note", "The wallet asks you to approve the transaction."),
        smallBtn("Review pending payments", () => doAction("clear_pending", {})),
        el("div", "note", "The wallet checks pending payments and asks before marking any payment not paid."));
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
    const savedWallets = Array.isArray(data.wallets) ? data.wallets : [];
    const wallets = [...new Set([...savedWallets.map((x) => x.name), ...mandates.map((x) => x.payer)].filter(Boolean))];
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
        const withdrawAmount = amountInput("Amount to withdraw, ETH");
        const withdraw = el("div", "act-row");
        withdraw.append(withdrawAmount, smallBtn("Withdraw amount", () => {
            const amount = withdrawAmount.value.trim();
            if (!amount || !ETH_RE.test(amount)) { err.textContent = "Enter an amount such as 0.5."; return; }
            err.textContent = "";
            doAction("recurring_withdraw", { payer: w, amount, sweep_gas: false });
        }));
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
        box.append(fund, withdraw, err, more, el("div", "note", "Every one of these asks for your keystore password in the approval window."));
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

const THEME_NEXT = { dark: "light", light: "auto", auto: "dark" };
const THEME_LABEL = { dark: "Dark", light: "Light", auto: "System" };

function getTheme() {
    const saved = extensionPrefs.theme;
    return saved === "dark" || saved === "light" ? saved : "auto";
}

function renderTheme() {
    const theme = getTheme();
    const system = theme === "auto";
    const dark = system ? themeMedia.matches : theme === "dark";
    if (system) delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = theme;
    $("themeIcon").setAttribute("href", dark ? "#moon" : "#sun");
    $("themeAuto").hidden = !system;
    const label = `Theme: ${THEME_LABEL[theme]}. Switch to ${THEME_LABEL[THEME_NEXT[theme]]}.`;
    $("themeBtn").setAttribute("aria-label", label);
    $("themeBtn").dataset.tip = label;
}

function cycleTheme() {
    extensionPrefs.theme = THEME_NEXT[getTheme()];
    renderTheme();
    savePrefs().catch(console.error);
}

let refreshPrivacyPanel = () => {};

function openPrivacy(body) {
    const refresh = renderPrivacyControls(body);
    refreshPrivacyPanel = () => {
        if (page === "Privacy") refresh();
    };
    refresh();
}

function renderPrivacyControls(body, { onboarding = false, onState = () => {} } = {}) {
    const modes = ["regular", "enhanced", "maximum"];
    const descriptions = [
        "Chain traffic and remote model requests use direct connections.",
        "Tor routes chain traffic and requests to remote model providers.",
        "Tor routes chain traffic, and AI inference uses zkAPI. This requires a configured zkAPI client.",
    ];
    const details = el("div", "privacy-descriptions");
    details.id = onboarding ? "setup-privacy-descriptions" : "privacy-descriptions";
    details.append(...descriptions.map((text, index) => {
        const item = el("p", "note");
        item.append(el("strong", "", LEVEL_LABELS[index]), document.createTextNode(" " + text));
        return item;
    }));
    const { slider, labels } = levelSlider("Privacy mode", details.id, 0);
    const controls = el("div", "actions-box");
    const status = el("div", "note");
    status.setAttribute("role", "status");
    const active = el("div", "note");
    active.setAttribute("aria-live", "polite");
    const apply = smallBtn("Apply Regular", () => {
        if (!apply.disabled) link?.postMessage({ t: "privacy_set", mode: modes[Number(slider.value)] });
    });
    controls.append(el("p", "note", "Privacy controls how your wallet connects."),
        slider, labels, details, active, status, apply);
    const zk = el("div", "privacy-zk");
    body.append(controls, zk);
    const manage = setupButton("Manage zkAPI", () => openSetupPanel("Privacy", manage));
    let preview = null;
    let requestedFrom = null;
    const refresh = () => {
        if (state.ready && panelProtocol >= 3 && link && link !== requestedFrom) {
            requestedFrom = link;
            link.postMessage({ t: "privacy_get" });
        }
        const p = state.privacy || {};
        if (p.mode === preview && !p.blocked) preview = null;
        const selection = p.target || preview || p.pending || p.mode || "regular";
        const index = modes.indexOf(selection);
        const legacyEngine = !!state.ready && typeof state.ready.tor !== "boolean";
        slider.value = index;
        slider.setAttribute("aria-valuetext", LEVEL_LABELS[index]);
        slider.disabled = !!p.changing;
        apply.disabled = !link || !(panelProtocol >= 3) || !state.ready || legacyEngine || !!p.changing || chatBusy();
        apply.hidden = p.mode === selection && !p.blocked;
        apply.textContent = `Apply ${LEVEL_LABELS[index]}`;
        active.textContent = p.mode && !p.blocked
            ? `${LEVEL_LABELS[modes.indexOf(p.mode)]} is active.`
            : p.blocked ? "" : "Your current routing is active.";
        status.textContent = panelProtocol === null ? "Connecting to the extension…"
            : panelProtocol < 3 ? "Reload the extension to change privacy modes."
            : !state.ready ? "Connect to the wallet to change privacy mode."
            : legacyEngine ? "Wallet connected. Update the wallet companion to use privacy modes."
            : p.changing ? "Applying privacy mode. Check the approval window if prompted."
            : chatBusy() ? "Finish the open request before changing privacy mode."
            : p.error || (p.blocked ? "Apply a privacy mode again before chat can resume." : "");
        status.hidden = !status.textContent;
        if (p.mode === "maximum" && !p.blocked) {
            if (!zk.childElementCount) zk.append(...(onboarding ? [manage] : zkapiControls()));
        } else if (zk.childElementCount) {
            zk.replaceChildren();
        }
        onState(preview !== null);
    };
    slider.oninput = slider.onchange = () => {
        preview = modes[Number(slider.value)];
        refresh();
    };
    return refresh;
}

function zkapiControls() {
    const client = el("div");
    const info = el("div","note");
    const check = async type => {
        info.textContent = type === "zk_start" ? "Starting client…" : "Checking components…";
        const reply = await settingsRequest(type);
        info.textContent = reply.message;
    };
    client.append(smallBtn("Check components",()=>check("zk_status")),smallBtn("Start configured client",()=>check("zk_start")),info);
    client.append(smallBtn("Stop managed client",()=>check("zk_stop")),smallBtn("Open setup in terminal",()=>{
        if (!link || chatBusy()) return toastMsg("Connect and finish any open request first.");
        link.postMessage({t:"zk_setup"}); closeOverlay();
    }),smallBtn("Open recovery menu in terminal",()=>{
        if (!link || chatBusy()) return toastMsg("Connect and finish any open request first.");
        link.postMessage({t:"zk_manage"}); closeOverlay();
    }));
    client.append(el("div", "note", "Setup and recovery need a supported Linux desktop terminal. If it cannot open from Chrome, open the terminal wallet from Ubuntu to finish setup or recovery, then return here and check components."));
    const operation = setupSelect("Funding operation",[["deposit","Deposit"],["topup","Top up (withdraw, then deposit)"],["withdrawal","Withdraw entire private note"],["resume_withdrawal","Resume reserved withdrawal"],["return","Return public ETH"],["return_all","Return all public ETH after fees"]],"deposit");
    const amount = textInput("Amount in ETH",48), destination = textInput("Destination address",42);
    const savedBox = el("div", "act-row"), savedResult = el("div", "note");
    savedBox.append(smallBtn("Choose a saved destination", async () => {
        savedResult.textContent = "Loading saved addresses…";
        const result = await read({intent:"status", sections:["wallets","payees"]});
        if (!result?.ok) { savedResult.textContent = result?.message || result?.text || "Could not load saved addresses."; return; }
        const entries = [
            ...(Array.isArray(result.data?.wallets) ? result.data.wallets.map(x => ({...x, kind:"Wallet"})) : []),
            ...(Array.isArray(result.data?.payees) ? result.data.payees.filter(x => x.status === "active").map(x => ({...x, kind:"Payee"})) : []),
        ].filter(x => typeof x.name === "string" && typeof x.address === "string" && /^0x[0-9a-fA-F]{40}$/.test(x.address));
        if (!entries.length) { savedResult.textContent = "No saved addresses are available."; return; }
        const choices = setupSelect("Saved destination", [["", "Choose an address"], ...entries.map(x => [x.address, `${x.kind}: ${x.name} · ${x.address}`])], "");
        choices.select.onchange = () => { if (choices.select.value) destination.value = choices.select.value; };
        savedResult.replaceChildren(choices.wrap);
    }), savedResult);
    const fields = () => {amount.hidden = ["withdrawal","resume_withdrawal","return_all"].includes(operation.select.value); amount.placeholder = operation.select.value === "topup" ? "Extra ETH to add" : "Amount in ETH"; destination.hidden = ["deposit","topup","resume_withdrawal"].includes(operation.select.value); savedBox.hidden = destination.hidden;};
    fields(); operation.select.onchange = fields;
    const funding = disclosure("zkAPI funding", operation.wrap,amount,destination,savedBox,
        el("div", "note", "For first funding, open setup and keep its terminal open while reviewing the deposit here. Complete a funding operation in one place at a time."),
        el("div","note","zkAPI funds are outside wallet payment caps. Review the quote and authorize it with the policy password."),
        el("div", "note", "After a top-up withdrawal completes, fund the displayed address with the extra ETH, then review a separate Deposit for the total shown in chat."),
        smallBtn("Review funding operation",()=>{ if (!link || chatBusy()) return toastMsg("Connect and finish any open request first."); link.postMessage({t:"zk_fund",operation:operation.select.value,amount:amount.value,destination:destination.value}); closeOverlay(); }));
    return [disclosure("zkAPI client and recovery", client), funding];
}

function helpPage() {
    const box = el("div");
    for (const line of [
        "Ask in chat to pay someone, request a payment, create a recurring schedule, or manage payees and tags.",
        "Wallet has network, read-permission, pending-payment and transaction controls.",
        "Payments has recurring schedules, deposits, payees, caps and open requests.",
        "Analytics shows recent payments, inspects activity and exports history. Privacy has Tor and zkAPI.",
        "Use the attachment button to add documents. Review and answer wallet approvals in the separate approval window.",
    ]) box.append(el("p", "note", line));
    return box;
}

function openSettings(body, showHelp) {
    const flag = el("div");
    flag.append(el("div", "note", "Clear a security flag after reviewing the activity. The wallet asks for the policy password when a flag is present."),
        smallBtn("Clear session flag", () => doAction("clear_session_flag", {})),
        smallBtn("Change policy password", () => doAction("change_policy_password", {})));
    const modelSettings = el("div", "setup-models");
    const fallback = textInput("Local Ollama fallback model (optional)", 200);
    fallback.value = extensionPrefs.fallbackModel || "";
    const localFallback = actionBox("Local fallback");
    localFallback.append(el("div","note","Ask before using a fallback model."), fallback, smallBtn("Save fallback", async () => {
        const previous = extensionPrefs.fallbackModel;
        extensionPrefs.fallbackModel = fallback.value.trim();
        try { await savePrefs(); toastMsg("Fallback saved for the next pipeline session."); }
        catch { extensionPrefs.fallbackModel = previous; toastMsg("Could not save fallback model."); }
    }));

    const data = el("div");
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

    const help = disclosure("Help", helpPage());
    body.append(modelSettings, filteringControls("settings-filtering"), localFallback,
        disclosure("Wallet security", flag), disclosure("Onboarding", setupButton("Run setup again", restartSetup)),
        disclosure("Conversations", data), help);
    if (showHelp) {
        help.open = true;
        help.firstChild.focus();
        help.scrollIntoView({ block: "nearest" });
    }
    renderModels(modelSettings);
}

buildTabs($("tabs"), PAGES, $("menuBody"), openPage);

/** The Wallet and Settings buttons open dropdown panels: show a down arrow, turned up while open. */
for (const id of ["walletBtn", "settingsBtn"]) {
    const b = $(id);
    if (!b) continue;
    b.classList.add("has-chev");
    b.append(icon("chevdown", 11));
}
