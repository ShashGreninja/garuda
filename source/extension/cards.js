/* Cards for what the engine answered. Every value comes from the engine's own fields; nothing here is written by
   the assistant, and nothing says a payment is approved, signed or sent unless the engine's `done` says so. */

function resultCard(m) {
    if (m.data && typeof m.data.effective_rate === "string") return rateCard(m.data);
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
        if (d && typeof d.tx_hash === "string") c.body.append(txRow(d.tx_hash, net));
        if (d && Array.isArray(d.steps)) stepLines(c.body, d.steps);
    }
    return c;
}

function rateCard(d) {
    const c = engineCard("Indicative exchange rate");
    c.body.append(
        row("Quote", `${d.amount_in} ${d.base} ≈ ${d.amount_out} ${d.quote}`),
        row("Effective rate", `${d.effective_rate} ${d.quote} per ${d.base}`),
        row("Source", d.source),
        row("Fetched", d.fetched_at)
    );
    return c;
}

function refusedRateCard(d, warning) {
    const c = engineCard("Indicative pool quotes", chip("Rate refused", "bad"), true);
    c.body.append(el("div", "banner bad", warning));
    for (const pool of d.pool_quotes) {
        const fee = (pool.fee_tier / 10000).toFixed(2);
        const rate = typeof pool.effective_rate === "string"
            ? ` (${pool.effective_rate} ${d.quote} per ${d.base})` : "";
        c.body.append(row(`${fee}% fee`, `${d.amount_in} ${d.base} ≈ ${pool.amount_out} ${d.quote}${rate}`));
    }
    return c;
}

/** A sequence's steps, as the engine answered each one (ENGINE-SOCKET `sequence`). */
function stepLines(body, steps) {
    const net = state.ready && state.ready.network;
    steps.forEach((st, i) => {
        const line = el("div", "line");
        line.append(chip(`Step ${i + 1}`, st.ok ? "ok" : "bad"), document.createTextNode(" " + (st.message || st.code || "")));
        body.append(line);
        if (st.ok && st.data && typeof st.data.effective_rate === "string") body.append(rateCard(st.data).card);
        if (st.code === "refused" && Array.isArray(st.data?.pool_quotes)) {
            body.append(refusedRateCard(st.data, st.message).card);
        }
        const txs = st.data && Array.isArray(st.data.txs) ? st.data.txs : [];
        for (const t of txs) if (t.tx_hash) body.append(txRow(t.tx_hash, net));
    });
}

/** ETH from an integer count of `unit` (1e9 for gwei, 1e18 for wei), exact, without trailing zeros. */
function toEth(v, decimals) {
    let n;
    try { n = BigInt(typeof v === "number" ? Math.trunc(v) : String(v).trim()); } catch { return null; }
    const neg = n < 0n;
    if (neg) n = -n;
    const base = 10n ** BigInt(decimals);
    const frac = (n % base).toString().padStart(decimals, "0").replace(/0+$/, "");
    return `${neg ? "-" : ""}${n / base}${frac ? "." + frac : ""}`;
}

/** An `insight` answer: `{columns, rows, truncated}`. Amount columns (`*_gwei`, `*_wei`) are shown in ETH. */
function insightCard(d) {
    const c = engineCard("Answer from your history");
    const cols = d && Array.isArray(d.columns) ? d.columns : [];
    const rows = d && Array.isArray(d.rows) ? d.rows : [];
    const unit = (col) => (/_gwei$/.test(col) ? 9 : /_wei$/.test(col) ? 18 : 0);
    const label = (col) => {
        const u = unit(col);
        const base = nice(String(col).replace(/_(g)?wei$/, ""));
        return u ? `${base} (ETH)` : base;
    };
    const cell = (col, v) => {
        if (v === null || v === undefined) return "-";
        const u = unit(col);
        if (u) return toEth(v, u) ?? String(v);
        return typeof v === "object" ? JSON.stringify(v) : String(v);
    };
    if (!rows.length) {
        c.body.append(el("div", "line muted", "No payments match."));
    } else if (rows.length === 1 && cols.length === 1) {
        c.body.append(el("div", "sub", label(cols[0])));
        c.body.append(el("div", "big", cell(cols[0], rows[0][0])));
    } else if (rows.length === 1) {
        cols.forEach((col, i) => c.body.append(row(label(col), cell(col, rows[0][i]), /hash|address/.test(col))));
    } else {
        const ul = el("ul", "list");
        for (const r of rows.slice(0, 200)) {
            const li = el("li");
            cols.forEach((col, i) => li.append(row(label(col), cell(col, r[i]), /hash|address/.test(col))));
            ul.append(li);
        }
        c.body.append(ul);
    }
    if (d && d.truncated) c.card.append(el("div", "card-foot", "More rows than shown"));
    return c;
}

/** A typed command's read (`tx`, `recent`, `responses`, `context`), from the engine's own fields. */
function queryCard(what, d) {
    const net = state.ready && state.ready.network;
    if (what === "tx") {
        const c = engineCard("Transaction");
        const t = d && d.transaction;
        if (!t) { c.body.append(el("div", "line muted", "No payment with that hash.")); return c; }
        c.body.append(el("div", "line", t.summary || `${orDash(t.amountDisplay)} to ${orDash(t.payeeName || t.payeeAddress)}`));
        c.body.append(row("Status", statusChip(t.status)), row("When", fmtWhen(t.occurredUtc)));
        if (t.txHash) c.body.append(txRow(t.txHash, net));
        for (const a of d.attachments || []) c.body.append(row("Attached", `${a.filename} (${Math.max(1, Math.round((a.size || 0) / 1024))} KB)`));
        for (const r of d.receipt || []) c.body.append(el("div", "note", r));
        for (const e of d.node_errors || []) c.body.append(el("div", "note", e.line || e.message));
        if ((d.same_transaction || []).length) c.body.append(el("div", "note", `${d.same_transaction.length} more payment(s) in the same transaction.`));
        return c;
    }
    if (what === "responses" || what === "recent") {
        const c = engineCard(what === "responses" ? "The engine's latest answers" : "Latest requests");
        const list = Array.isArray(d) ? d : [];
        if (!list.length) { c.body.append(el("div", "line muted", "Nothing yet.")); return c; }
        const ul = el("ul", "list");
        for (const r of list) {
            const li = el("li");
            const said = r.meta && typeof r.meta["105"] === "string" ? r.meta["105"] : "";
            li.append(document.createTextNode(r.message || said || r.intent || r.kind || "-"));
            const when = el("div", "when", r.at_utc || (r.requested_at ? fmtWhen(new Date(r.requested_at * 1000).toISOString()) : ""));
            if (r.code) when.append(statusChip(r.code));
            if (r.intent || r.kind) when.append(chip(r.intent || r.kind, "info"));
            li.append(when);
            ul.append(li);
        }
        c.body.append(ul);
        return c;
    }
    return statusCard(d, "Wallet context");
}

/** `rpcs`: the pinned networks and their providers, from the engine's latest `ready`. Never a URL. */
function networksCard(ready) {
    const c = engineCard("Networks and providers");
    const nets = ready && Array.isArray(ready.networks) ? ready.networks : [];
    if (!nets.length) { c.body.append(el("div", "line muted", "Not connected to the wallet yet.")); return c; }
    for (const n of nets) {
        const name = n.name === ready.network ? `${n.name} (active)` : n.name;
        c.body.append(row(name, `${orDash(n.rpc)}${(n.rpcs || []).length > 1 ? ` · also ${n.rpcs.filter((x) => x !== n.rpc).join(", ")}` : ""}`));
    }
    c.body.append(el("div", "note", "Switch with `network <name>`; providers with `rpc use <name>`, `rpc add <network> <name> <url>` or `rpc remove <name>`."));
    return c;
}

function statusWord(txs) {
    return txs.every((t) => t.status === "sent" || t.status === "confirmed") ? "Sent" : txs.some((t) => t.status === "sent") ? "Partly sent" : "Not sent";
}
function statusKind(txs) {
    return txs.every((t) => t.status === "sent" || t.status === "confirmed") ? "ok" : txs.some((t) => t.status === "sent") ? "pending" : "bad";
}

function errorCard(m) {
    if (m.code === "refused" && Array.isArray(m.data?.pool_quotes)) return refusedRateCard(m.data, m.message);
    const c = engineCard("Not completed", chip("Refused", "bad"), true);
    c.body.append(el("div", "line", codeWords(m)));
    if (m.message && !(m.code in CODE_WORDS && m.message === m.code)) c.body.append(el("div", "note", m.message));
    if (m.data && Array.isArray(m.data.steps)) stepLines(c.body, m.data.steps);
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

const ACRONYMS = { id: "ID", rpc: "RPC", eth: "ETH", ens: "ENS", tx: "Tx", url: "URL", sql: "SQL", gwei: "Gwei", wei: "Wei", utc: "UTC", api: "API" };

/** A field name for people: `access_mode` becomes "Access Mode", `rpc` becomes "RPC". */
function nice(k) {
    return String(k).replace(/_/g, " ").trim().split(/\s+/).map((w) => ACRONYMS[w.toLowerCase()] || w.charAt(0).toUpperCase() + w.slice(1)).join(" ");
}

function statusCard(data, title) {
    const c = engineCard(title || "Wallet status");
    if (!data || typeof data !== "object") {
        c.body.append(el("div", "line muted", "Nothing to show."));
        return c;
    }
    for (const [k, v] of Object.entries(data)) {
        if (Object.keys(data).length > 1) c.body.append(el("div", "sub", nice(k)));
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
        // Each wallet's own limit over everything it sends (policy engine D205).
        const wallets = v && Array.isArray(v.wallets) ? v.wallets : [];
        if ((!Array.isArray(list) || !list.length) && !wallets.length) return none();
        for (const w of wallets) {
            body.append(row(`wallet ${w.name}`, w.weekly_cap_eth ? `${orDash(w.weekly_left_eth)} left of ${w.weekly_cap_eth} ETH this week, to anyone` : "no weekly limit"));
            if (w.weekly_cap_eth) body.append(meter(w.weekly_cap_eth, w.week_total_eth));
            if (w.tx_cap_eth) body.append(row("per payment", `${w.tx_cap_eth} ETH`));
        }
        for (const p of Array.isArray(list) ? list : []) {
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
        for (const [a, b] of Object.entries(v)) body.append(row(nice(a), typeof b === "object" ? "…" : b));
    } else if (Array.isArray(v)) {
        body.append(el("div", "line", `${v.length} entries`));
    } else {
        body.append(el("div", "line", orDash(v)));
    }
}
