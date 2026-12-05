/* Shared by the panel and the approval window. Everything is drawn with textContent: nothing from the
   engine or the assistant is ever parsed as HTML. */

const SVG_NS = "http://www.w3.org/2000/svg";

function el(tag, cls, text) {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined && text !== null) e.textContent = text;
    return e;
}

function icon(id, size) {
    const svg = document.createElementNS(SVG_NS, "svg");
    svg.setAttribute("width", String(size || 16));
    svg.setAttribute("height", String(size || 16));
    svg.setAttribute("aria-hidden", "true");
    const use = document.createElementNS(SVG_NS, "use");
    use.setAttribute("href", "#" + id);
    svg.append(use);
    return svg;
}

/** An icon-only button with an accessible name and a tooltip. */
function iconBtn(id, label, fn, size) {
    const b = el("button", "icon-btn");
    b.type = "button";
    b.setAttribute("aria-label", label);
    b.dataset.tip = label;
    b.append(icon(id, size || 16));
    if (fn) b.onclick = fn;
    return b;
}

const orDash = (v) => (v === null || v === undefined || v === "" ? "-" : String(v));

function row(k, v, mono) {
    const r = el("div", "row");
    r.append(el("span", "k", k));
    const val = el("span", "v" + (mono ? " mono" : ""));
    if (v instanceof Node) val.append(v);
    else val.textContent = orDash(v);
    r.append(val);
    return r;
}

function chip(text, kind) {
    return el("span", "chip-s " + (kind || "info"), text);
}

function statusChip(status) {
    const st = String(status || "");
    const kind = /^(sent|confirmed|ok|paid)$/.test(st)
        ? "ok"
        : /^(reverted|abandoned|dropped|failed|not_sent|cancelled)$/.test(st)
            ? "bad"
            : /^(pending|unknown|waiting)$/.test(st)
                ? "pending"
                : "info";
    return chip(st.replace(/_/g, " ") || "-", kind);
}

/** A card the engine built from resolved wallet data. The header says so; assistant text never uses this. */
function engineCard(title, chipEl, refused) {
    const wrap = el("div", "msg engine");
    const card = el("div", "card" + (refused ? " refused" : ""));
    const head = el("div", "card-head");
    const ico = el("span", "ico");
    ico.append(icon(refused ? "close" : "shield", 14));
    head.append(ico, el("span", "title", title));
    if (chipEl) head.append(chipEl);
    const body = el("div", "card-body");
    card.append(head, body);
    wrap.append(card);
    return { wrap, card, body, head };
}

/** Copy text and show a brief confirmation on the button that asked. */
async function copyText(text, btn) {
    try { await navigator.clipboard.writeText(text); } catch { return false; }
    if (btn) {
        const old = btn.firstChild;
        btn.replaceChildren(icon("check", 15));
        btn.classList.add("done");
        setTimeout(() => { btn.replaceChildren(old); btn.classList.remove("done"); }, 1400);
    }
    return true;
}

/** 0x + 40 hex: the ends are emphasised because those are the characters people check. */
function addressEl(addr) {
    const a = el("div", "addr");
    const t = String(addr || "");
    if (/^0x[0-9a-fA-F]{40}$/.test(t)) {
        a.append(el("b", "", t.slice(0, 8)), el("span", "", t.slice(8, 36)), el("b", "", t.slice(36)));
    } else {
        a.textContent = t;
    }
    return a;
}

const short = (addr) => (/^0x[0-9a-fA-F]{40}$/.test(String(addr)) ? `${addr.slice(0, 6)}…${addr.slice(-4)}` : orDash(addr));

/** A short address with copy and show-full controls. Long values wrap instead of breaking the layout. */
function addrChip(addr) {
    const w = el("span", "addr-chip");
    const t = String(addr || "");
    const a = el("span", "a", short(t));
    w.append(a);
    if (/^0x[0-9a-fA-F]{40}$/.test(t)) {
        let full = false;
        w.append(
            iconBtn("copy", "Copy address", function () { copyText(t, this); }, 14),
            iconBtn("expand", "Show full address", () => { full = !full; a.textContent = full ? t : short(t); }, 14)
        );
    }
    return w;
}

/** `done.code` in plain words. Unknown codes are shown as a refusal, never as success. */
const CODE_WORDS = {
    indexer_unavailable: "The chain indexer could not be reached, so nothing could be fetched from the chain.",
    declined: "You declined, so nothing was sent.",
    wrong_password: "That password was wrong. Nothing was sent.",
    weak_password: "That password is too short.",
    no_password: "No policy password is set yet. Set one from the command line first.",
    locked: "Too many wrong passwords. Wait a moment before trying again.",
    bad_request: "That request wasn't valid, so nothing ran.",
    bad_message: "That request wasn't valid, so nothing ran.",
    unknown_payer: "That wallet isn't one of yours.",
    unknown_payee: "That payee isn't saved yet.",
    unknown_tag: "That tag doesn't exist.",
    duplicate_payee: "That payee is listed twice.",
    exists: "That name or address is already saved.",
    stale: "That request was too old to run. Ask again.",
    policy_denied: "Your policy doesn't allow this, so nothing was sent.",
    preflight_failed: "The wallet couldn't prepare this payment. Nothing was sent.",
    simulation_failed: "Simulated on the network first, this payment would fail. Nothing was signed.",
    wallet_locked: "That wallet is locked. Nothing was signed; unlock it with the policy password first.",
    key_file_unsafe: "The wallet's key file could be read by another user, so nothing was signed. Run chmod 600 on it.",
    ledger_failed: "The Ledger couldn't sign. Plug it in, unlock it and open the Ethereum app.",
    simulation_changed: "What this payment would do changed after the card was shown. Nothing was signed; try again.",
    keystore_mismatch: "That keystore doesn't match the wallet. Nothing was sent.",
    signing_failed: "Signing failed. Nothing was sent.",
    not_sent: "Some or all payments were not sent.",
    unknown_outcome: "The result is unknown. The payment stays pending until it is checked.",
    refused: "The wallet refused this, so nothing changed.",
    bad_rpc: "The network provider didn't answer correctly. Nothing changed.",
    unsupported: "That isn't built yet.",
    busy: "The wallet is busy with another request.",
    expired: "The question timed out, so nothing was sent.",
    disconnected: "The connection ended, so nothing was sent.",
    engine_error: "The wallet engine had an internal error. Nothing was sent.",
    not_found: "I couldn't find that.",
    not_pending: "That one is already settled.",
    cancelled: "That was cancelled.",
};

function codeWords(m) {
    let text = CODE_WORDS[m.code] || "The wallet refused this. Nothing was sent.";
    if (m.code === "bad_rpc" && /connection refused/i.test(m.message)
        && /http:\/\/(?:127\.0\.0\.1|localhost):8545(?:\/|\s|$)/.test(m.message)) {
        return "The local Anvil network is unavailable. Close and reopen the wallet and try again. If it stays offline, update or reinstall the wallet companion. You can still select a public testnet.";
    }
    if (m.code === "unsupported" && m.data?.intent === "rate") return "Exchange rate unavailable.";
    if (m.code === "unsupported" && m.data && m.data.intent) text = `"${m.data.intent}" isn't built yet.`;
    return text;
}

function fmtWhen(s) {
    return s ? String(s).replace("T", " ").slice(0, 16) : "";
}

const EXPLORERS = { sepolia: "https://sepolia.etherscan.io/tx/", hoodi: "https://hoodi.etherscan.io/tx/" };
const TX_RE = /^0x[0-9a-fA-F]{64}$/;

/** A transaction hash: short form, a testnet explorer link where one exists, and a copy button. */
function txRow(hash, network) {
    const r = el("div", "txline");
    r.append(el("span", "k", "Transaction"));
    const v = el("span", "v mono");
    const label = `${hash.slice(0, 10)}…${hash.slice(-6)}`;
    const base = EXPLORERS[network];
    if (base && TX_RE.test(hash)) {
        const a = el("a", "link", label);
        a.href = base + hash;
        a.target = "_blank";
        a.rel = "noopener noreferrer";
        v.append(a);
    } else {
        v.append(document.createTextNode(label));
    }
    v.append(iconBtn("copy", "Copy transaction hash", function () { copyText(hash, this); }, 14));
    r.append(v);
    return r;
}

/* Prompt history (the up arrow) is kept in localStorage, readable by anything with the browser
   profile, so a prompt that looks like it holds a secret is never saved there (pipeline D123):
   a 64-hex key, an RPC URL with a key in its path or query, a "key = ..." pair or a known key prefix. */
const SECRET_HINTS = [
    /\b(?:0x)?[0-9a-fA-F]{64}\b/,
    /\bhttps?:\/\/[^\s/@]+@/i,
    /\bhttps?:\/\/[^\s/?#]+[/?#][^\s]*[A-Za-z0-9_-]{16,}/i,
    /\b(?:api[_-]?key|access[_-]?token|token|secret|password|passwd|pwd)\s*[:=]\s*\S+/i,
    /\b(?:sk-[A-Za-z0-9_-]{16,}|gsk_[A-Za-z0-9]{16,}|xprv[1-9A-HJ-NP-Za-km-z]{20,}|AKIA[0-9A-Z]{16}|hf_[A-Za-z0-9]{20,})/,
];
function keepInHistory(text) {
    return typeof text === "string" && !SECRET_HINTS.some((re) => re.test(text));
}
