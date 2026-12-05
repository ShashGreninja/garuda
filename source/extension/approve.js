/* Approval window: the only page with password fields. It draws the engine's prompt from the engine's own
   fields and sends the answer to the service worker, which accepts it only from this page. */

const $ = (id) => document.getElementById(id);
const main = $("main");
const PROMPT_TTL_MS = 10 * 60 * 1000;
const TAG_RE = /^[a-z0-9 _-]{1,32}$/;
let link = null;
let current = null;
let shownId = null;
let timer = null;
let working = false;

function connectWorker() {
    link = chrome.runtime.connect({ name: "approve" });
    link.onMessage.addListener((m) => {
        if (m.k === "snap" || m.k === "state") show(m.state.prompt);
    });
    link.onDisconnect.addListener(() => {
        link = null;
        setTimeout(connectWorker, 1000);
    });
}

function answer(a) {
    if (!link || !current) return;
    link.postMessage({ t: "answer", re: current.id, answer: a });
    working = true;
    main.replaceChildren(el("div", "banner info", "Sent to your wallet. Waiting for the result…"));
    $("title").textContent = "Working…";
}

function show(p) {
    current = p;
    if (p) working = false;
    if (!p) {
        shownId = null;
        if (working) return; // answered: the result (or a retry prompt) is on its way
        $("title").textContent = "Nothing waiting";
        $("timer").textContent = "";
        main.replaceChildren(el("div", "banner info", "There is nothing to approve right now. You can close this window."));
        return;
    }
    if (shownId === p.id) return;
    shownId = p.id;
    main.replaceChildren();
    // Written by the engine, never the assistant: an external agent asked for this (policy engine D201).
    if (typeof p.origin === "string" && p.origin) {
        main.append(el("div", "banner bad", `⚠ Requested by ${p.origin}, not typed in this wallet. Check every line.`));
    }
    render(p.prompt);
    startTimer(p.at);
}

function startTimer(at) {
    clearInterval(timer);
    const tick = () => {
        const left = Math.max(0, at + PROMPT_TTL_MS - Date.now());
        const s = Math.floor(left / 1000);
        $("timer").textContent = left ? `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")} left` : "Expired";
    };
    tick();
    timer = setInterval(tick, 1000);
}

function passwordField(label) {
    const wrap = el("div");
    const l = el("label", "field", label);
    const i = document.createElement("input");
    i.type = "password";
    i.autocomplete = "off";
    i.spellcheck = false;
    l.htmlFor = i.id = "pw" + Math.random().toString(36).slice(2, 7);
    wrap.append(l, i);
    return { wrap, input: i };
}

function triesLine(p) {
    return p.wrong_tries > 0 ? el("div", "tries", `Wrong password (${p.wrong_tries}/3).`) : null;
}

function btn(label, cls, fn) {
    const b = el("button", "btn" + (cls ? " " + cls : ""), label);
    b.type = "button";
    b.onclick = fn;
    return b;
}

function actions(...bs) {
    const a = el("div", "foot-actions");
    a.append(...bs);
    return a;
}

function render(p) {
    if (p.kind === "approve") return renderApprove(p);
    if (p.kind === "password" || p.kind === "keystore_password") return renderPassword(p);
    if (p.kind === "keystore_file") return renderKeystoreFile(p);
    if (p.kind === "new_password") return renderNewPassword(p);
    if (p.kind === "confirm") return renderConfirm(p);
    if (p.kind === "pipeline_choice") return renderPipelineChoice(p);
    if (p.kind === "pipeline_fallback") {
        $("title").textContent = "Use fallback model?";
        main.append(el("div", "banner info", p.question));
        for (const [value,label] of [["once","Once"],["always","Always this session"],["never","Decline for this session"]]) {
            main.append(btn(label, "", () => answer({kind:"fallback",value})));
        }
        return;
    }
    if (p.kind === "stuck") return renderStuck(p);
    $("title").textContent = "Unsupported question";
    main.append(el("div", "banner bad", `This window can't show a "${p.kind}" question. It will be declined.`), actions(btn("Decline", "", () => answer({ kind: "cancel" }))));
}

function renderPipelineChoice(p) {
    $("title").textContent = "Choose a record";
    main.append(el("div", "banner info", p.question || "Choose a record to continue."));
    (p.options || []).forEach((option, index) => {
        main.append(btn(option, "", () => answer({ kind: "choice", index })));
    });
    main.append(actions(btn("Cancel", "", () => answer({ kind: "cancel" }))));
}

/* ---------- approve ---------- */

function renderApprove(p) {
    const c = p.card;
    $("title").textContent = "Approve payment";
    main.append(el("div", "banner info", "Check the address. Everything here comes from your wallet, not from the assistant."));
    const edits = [];

    const sec = engineCard("Payment");
    const pill = el("span", "pill testnet", `${c.network} · chain ${c.chain_id}`);
    sec.head.append(pill);
    sec.body.append(el("div", "big", `${c.total_eth} ETH`));
    sec.body.append(row("From", `${c.payer_name} · balance ${c.balance_eth} ETH`));

    (c.payments || []).forEach((pay, i) => {
        const blk = el("div", "pay-block");
        const who = el("span");
        who.append(document.createTextNode((pay.payee_name || "a new address") + " "), chip(pay.saved ? "saved" : "NOT SAVED", pay.saved ? "ok" : "bad"));
        blk.append(row("To", who), addressEl(pay.payee_address), row("Amount", `${pay.amount_eth} ETH`));
        blk.append(row("Caps", `per payment ${orDash(pay.tx_cap_eth ?? "none")} · weekly ${orDash(pay.weekly_cap_eth ?? "none")}`));
        blk.append(row("This week", `${pay.week_total_eth} ETH including this payment`));
        if (!pay.saved) blk.append(el("div", "banner bad", "NOT SAVED: this is a new address. Check every character."));
        if (pay.over_cap) blk.append(el("div", "banner bad", "OVER CAP: allowed only with the policy password."));
        blk.append(tagPicker(pay, i, c.tags || [], edits));
        sec.body.append(blk);
    });
    main.append(sec.wrap);

    if ((c.notes || []).length || (c.files || []).length) {
        const how = engineCard("How it is sent");
        for (const n of c.notes || []) how.body.append(el("div", "line", n));
        for (const f of c.files || []) how.body.append(el("div", "line mono", `File: ${f}`));
        main.append(how.wrap);
    }
    // What the transactions did when the engine simulated them on the node (D223): engine lines only.
    if ((c.simulation || []).length) {
        const sim = engineCard("Simulated before signing");
        for (const s of c.simulation) sim.body.append(el("div", "line", s));
        main.append(sim.wrap);
    }
    main.append(row("Total", `${c.total_eth} ETH + gas up to ${c.max_fee_eth} ETH`));

    // A Ledger signs it (D227): no password here; the device shows each transaction to confirm.
    const ledger = c.signer === "ledger";
    const pw = passwordField(`Keystore password for ${c.payer_name}`);
    const tries = triesLine(p);
    const err = el("div", "tries");
    if (ledger) main.append(el("div", "banner", "Approve here, then check and confirm each transaction on your Ledger."));
    else main.append(pw.wrap);
    if (tries) main.append(tries);
    main.append(err);

    const go = () => {
        const secret = ledger ? "" : pw.input.value;
        if (!secret && !ledger) { err.textContent = "Type the keystore password."; return; }
        const tags = [];
        for (const e of edits) {
            const t = e.read();
            if (t.error) { err.textContent = t.error; return; }
            if (t.changed) tags.push({ payment: e.index, tag: t.tag, link: t.link });
        }
        pw.input.value = "";
        answer(tags.length ? { kind: "approve", secret, tags } : { kind: "secret", secret });
    };
    pw.input.addEventListener("keydown", (e) => { if (e.key === "Enter") go(); });
    main.append(actions(btn("Decline", "", () => answer({ kind: "cancel" })), btn(ledger ? "Approve, then sign on Ledger" : "Approve and sign", "primary", go)));
    if (!ledger) {
        main.append(el("div", "fine", "The password goes only to your wallet engine. It is never sent to the assistant."));
        pw.input.focus();
    }
}

function tagPicker(pay, index, tagNames, edits) {
    const wrap = el("div");
    const l = el("label", "field", "Tag");
    const sel = document.createElement("select");
    l.htmlFor = sel.id = "tag" + index;
    const names = [...new Set([pay.tag, ...tagNames, "uncategorized"].filter(Boolean))];
    for (const n of names) {
        const o = el("option", "", n);
        o.value = n;
        sel.append(o);
    }
    const nw = el("option", "", "New tag…");
    nw.value = "\u0000new";
    sel.append(nw);
    sel.value = pay.tag;

    const source = pay.tag_source ? ` (${pay.tag_source}${pay.tag_is_new ? ", new" : ""})` : "";
    l.textContent = `Tag${source}`;

    const text = document.createElement("input");
    text.type = "text";
    text.className = "field-input";
    text.placeholder = "new tag name";
    text.maxLength = 32;
    text.hidden = true;
    sel.addEventListener("change", () => { text.hidden = sel.value !== "\u0000new"; if (!text.hidden) text.focus(); });

    const lk = document.createElement("input");
    lk.type = "checkbox";
    lk.id = "link" + index;
    const lkl = el("label", "", pay.payee_name ? `Link ${pay.payee_name} to this tag` : "Link this payee to this tag");
    lkl.htmlFor = lk.id;
    const chk = el("div", "check");
    chk.append(lk, lkl);

    wrap.append(l, sel, text, chk);
    if (pay.suggested_tag) wrap.append(el("div", "note", `The assistant suggested: ${pay.suggested_tag}`));

    edits.push({
        index,
        read() {
            let tag = sel.value;
            if (tag === "\u0000new") {
                tag = text.value.trim().toLowerCase();
                if (!TAG_RE.test(tag)) return { error: "A new tag needs 1 to 32 letters, digits, spaces, - or _." };
            }
            return { tag, link: lk.checked, changed: tag !== pay.tag || lk.checked };
        },
    });
    return wrap;
}

/* ---------- other prompts ---------- */

function renderPassword(p) {
    const isPolicy = p.kind === "password";
    $("title").textContent = isPolicy ? "Policy password" : "Add wallet";
    const c = engineCard(isPolicy ? "Policy password needed" : "Keystore password");
    if (isPolicy) {
        c.body.append(el("div", "line", `Needed because: ${p.reason}.`));
        for (const d of p.details || []) c.body.append(el("div", "line muted", d));
    } else {
        c.body.append(el("div", "line", `This proves the keystore holds the address for "${p.wallet}".`));
    }
    main.append(c.wrap);
    const pw = passwordField(isPolicy ? "Policy password" : `Keystore password of "${p.wallet}"`);
    main.append(pw.wrap);
    const t = triesLine(p);
    if (t) main.append(t);
    const go = () => {
        const secret = pw.input.value;
        if (!secret) return;
        pw.input.value = "";
        answer({ kind: "secret", secret });
    };
    pw.input.addEventListener("keydown", (e) => { if (e.key === "Enter") go(); });
    main.append(actions(btn("Cancel", "", () => answer({ kind: "cancel" })), btn("Send", "primary", go)));
    pw.input.focus();
}

function renderKeystoreFile(p) {
    $("title").textContent = "Add wallet";
    const c = engineCard("Choose the keystore file");
    c.body.append(el("div", "line", `Pick the Foundry keystore file for "${p.wallet}". It stays encrypted and goes only to your wallet engine.`));
    main.append(c.wrap);
    const f = document.createElement("input");
    f.type = "file";
    const note = el("div", "tries");
    main.append(f, note);
    main.append(actions(btn("Cancel", "", () => answer({ kind: "cancel" })), btn("Send", "primary", async () => {
        const file = f.files[0];
        if (!file) { note.textContent = "Choose a file first."; return; }
        if (file.size > 8192) { note.textContent = "That file is over 8 KiB, so it is not a keystore."; return; }
        let keystore;
        try { keystore = JSON.parse(await file.text()); } catch { note.textContent = "That file is not a JSON keystore."; return; }
        answer({ kind: "keystore", keystore });
    })));
}

function renderNewPassword() {
    $("title").textContent = "Choose the policy password";
    main.append(el("div", "banner info", "At least 4 characters. Nobody can recover it for you."));
    const a = passwordField("New password");
    const b = passwordField("Repeat it");
    const note = el("div", "tries");
    main.append(a.wrap, b.wrap, note);
    main.append(actions(btn("Cancel", "", () => answer({ kind: "cancel" })), btn("Send", "primary", () => {
        if (a.input.value.length < 4) { note.textContent = "Use at least 4 characters."; return; }
        if (a.input.value !== b.input.value) { note.textContent = "They didn't match."; return; }
        const secret = a.input.value;
        a.input.value = b.input.value = "";
        answer({ kind: "secret", secret });
    })));
    a.input.focus();
}

function renderConfirm(p) {
    $("title").textContent = "Please confirm";
    const c = engineCard("Confirm");
    for (const l of p.lines || []) {
        c.body.append(el("div", "line", `• ${l.text}${l.needs_password ? "  (needs the policy password)" : ""}`));
    }
    main.append(c.wrap);
    const decline = btn("No", "", () => answer({ kind: "no" }));
    main.append(actions(decline, btn("Yes", "primary", () => answer({ kind: "yes" }))));
    main.append(actions(btn("Stop", "", () => answer({ kind: "cancel" }))));
    decline.focus();
}

function renderStuck(p) {
    $("title").textContent = "Payment stuck";
    const c = engineCard("A payment is not going through", chip("Stuck", "pending"));
    for (const l of p.lines || []) c.body.append(el("div", "line", `• ${l}`));
    main.append(c.wrap);
    const ch = el("div", "choices");
    for (const x of p.choices || []) ch.append(btn(x.replace(/_/g, " "), "", () => answer({ kind: "choice", choice: x })));
    main.append(ch, actions(btn("Stop watching", "", () => answer({ kind: "cancel" }))));
}

connectWorker();
