/* Cards for what the engine answered. Every value comes from the engine's own fields; nothing here is written by
   the assistant, and nothing says a payment is approved, signed or sent unless the engine's `done` says so. */

function resultCard(m) {
    const txs = m.data && Array.isArray(m.data.txs) ? m.data.txs : null;
    const net = state.ready && state.ready.network;
    const c = engineCard(txs ? "Payment result" : "Done", chip(txs ? statusWord(txs) : "Done", txs ? statusKind(txs) : "ok"));
    if (txs && txs.length) {
        for (const t of txs) {
            const line = el("div", "line");
            line.append(statusChip(t.status), document.createTextNode(" " + (t.summary || `Payment to ${short(t.payee_address)}`)));
            c.body.append(line);
            if (t.tx_hash) c.body.append(txRow(t.tx_hash, net));
        }
    } else {
        c.body.append(el("div", "line", m.message || "Done."));
        const d = m.data;
        if (d && d.uri) c.body.append(row("Payment link", d.uri, true));
        if (d && d.address && d.name) c.body.append(row(d.name, addrChip(d.address)));
    }
    return c;
}

function statusWord(txs) {
    return txs.every((t) => t.status === "sent" || t.status === "confirmed") ? "Sent" : txs.some((t) => t.status === "sent") ? "Partly sent" : "Not sent";
}
function statusKind(txs) {
    return txs.every((t) => t.status === "sent" || t.status === "confirmed") ? "ok" : txs.some((t) => t.status === "sent") ? "pending" : "bad";
}

function errorCard(m) {
    const c = engineCard("Not completed", chip("Refused", "bad"), true);
    c.body.append(el("div", "line", codeWords(m)));
    if (m.message && !(m.code in CODE_WORDS && m.message === m.code)) c.body.append(el("div", "note", m.message));
    c.card.append(el("div", "card-foot", m.code));
    return c;
}

function historyCard(rows, title) {
    const c = engineCard(title || "History");
    if (!Array.isArray(rows) || !rows.length) {
        c.body.append(el("div", "line muted", "No payments match."));
        return c;
    }
    const ul = el("ul", "list");
    for (const r of rows) {
        const li = el("li");
        li.append(document.createTextNode(r.summary || `${orDash(r.amountDisplay)} to ${orDash(r.payeeName || r.payeeAddress)}`));
        const when = el("div", "when");
        when.append(document.createTextNode(fmtWhen(r.occurredUtc)), statusChip(r.status));
        if (r.source === "chain") when.append(chip(r.direction === "in" ? "received" : "on chain", "info"));
        li.append(when);
        if (r.txHash) li.append(txRow(r.txHash, state.ready && state.ready.network));
        ul.append(li);
    }
    c.body.append(ul);
    return c;
}

/** Transfers from the chain indexer (`activity`): engine-written summaries only. */
function activityCard(d) {
    const c = engineCard("On-chain activity", chip(d && d.network ? d.network : "chain", "info"));
    if (!d || typeof d !== "object") {
        c.body.append(el("div", "line", "Nothing to show."));
        return c;
    }
    if (d.warning) c.body.append(el("div", "note", d.warning));
    const rows = Array.isArray(d.rows) ? d.rows : [];
    if (!rows.length) {
        c.body.append(el("div", "line", "No transfers match."));
    } else {
        const ul = el("ul", "list");
        for (const r of rows) {
            const li = el("li");
            li.append(document.createTextNode(r.summary || `${r.direction === "in" ? "Received" : "Sent"} ${orDash(r.amount_eth)} ${orDash(r.asset)}`));
            const t = Number(r.time);
            const when = el("div", "when", (Number.isFinite(t) && t > 0 ? fmtWhen(new Date(t * 1000).toISOString()) + " UTC · " : ""));
            when.append(chip(r.direction === "in" ? "received" : r.direction === "self" ? "self" : "sent", r.failed ? "bad" : "info"));
            if (r.failed) when.append(document.createTextNode(" "), chip("failed", "bad"));
            if (!r.final) when.append(document.createTextNode(" "), chip("not final", "pending"));
            if (!r.in_history) when.append(document.createTextNode(" "), chip("not in history", "pending"));
            if (r.matches_request) when.append(document.createTextNode(" "), chip(`fits request #${r.matches_request}`, "ok"));
            li.append(when);
            if (r.tx_hash) li.append(txRow(r.tx_hash, d.network));
            ul.append(li);
        }
        c.body.append(ul);
    }
    const foot = [];
    if (Number.isFinite(d.unsynced)) foot.push(`${d.unsynced} not in history`);
    if (d.truncated) foot.push("more on the chain than shown");
    if (foot.length) c.card.append(el("div", "card-foot", foot.join(" · ")));
    return c;
}

function meter(cap, used) {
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
        c.body.append(el("div", "line muted", "Nothing to show."));
        return c;
    }
    for (const [k, v] of Object.entries(data)) {
        if (Object.keys(data).length > 1) c.body.append(el("div", "sub", k));
        section(c.body, k, v);
    }
    return c;
}

function section(body, k, v) {
    const none = () => body.append(el("div", "line muted", "(none)"));
    if (k === "wallets" && Array.isArray(v)) {
        if (!v.length) return none();
        const net = state.ready && state.ready.network;
        for (const w of v) {
            const b = el("div", "wallet-block");
            b.append(el("div", "wallet-name", w.name));
            const bal = el("div", "wallet-bal", orDash(w.balance_eth));
            bal.append(el("small", "", "ETH"));
            b.append(bal);
            const r = el("div", "row");
            r.append(addrChip(w.address));
            if (net) r.append(el("span", "tag testnet", net));
            b.append(r);
            body.append(b);
        }
    } else if (k === "caps") {
        const list = Array.isArray(v) ? v : v && v.payees;
        if (!Array.isArray(list) || !list.length) return none();
        for (const p of list) {
            body.append(row(p.name, p.weekly_cap_eth ? `${orDash(p.weekly_left_eth)} left of ${p.weekly_cap_eth} ETH` : "no weekly cap"));
            if (p.weekly_cap_eth) body.append(meter(p.weekly_cap_eth, p.week_total_eth));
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
