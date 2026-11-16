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
    svg.setAttribute("width", String(size || 14));
    svg.setAttribute("height", String(size || 14));
    svg.setAttribute("aria-hidden", "true");
    const use = document.createElementNS(SVG_NS, "use");
    use.setAttribute("href", "#" + id);
    svg.append(use);
    return svg;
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

/** A card the engine built, with the corner brackets and the "Wallet engine" tab. */
function engineCard(title, chipEl, refused) {
    const wrap = el("div", "msg engine");
    const card = el("div", "card" + (refused ? " refused" : ""));
    const head = el("div", "card-head");
    head.append(el("span", "title", title));
    if (chipEl) head.append(chipEl);
    const body = el("div", "card-body");
    card.append(head, body);
    wrap.append(card);
    const tab = el("span", "tag-engine");
    tab.append(icon("lock", 10), document.createTextNode("Wallet engine"));
    wrap.append(tab);
    return { wrap, card, body, head };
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

/** `done.code` in plain words. Unknown codes are shown as a refusal, never as success. */
const CODE_WORDS = {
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
    const b = el("button", "btn sm", "Copy");
    b.type = "button";
    b.onclick = async () => {
        try { await navigator.clipboard.writeText(hash); b.textContent = "Copied"; } catch { b.textContent = "Copy failed"; }
        setTimeout(() => { b.textContent = "Copy"; }, 1500);
    };
    v.append(b);
    r.append(v);
    return r;
}
