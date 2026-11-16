/* Service worker: owns the one native port and routes by who is asking.
 *
 * - The side panel (role "panel") may send plain text, ask to see the open approval, and clear the thread.
 * - The approval window (role "approve") is the only sender of `answer`, and only for the prompt that is open.
 * - Views are identified by their extension page URL, not by anything in the message.
 * - Passwords pass through here once, are never stored, and are never in the thread.
 */
chrome.sidePanel.setPanelBehavior({ openPanelOnActionClick: true }).catch(console.error);

const HOST = "com.ef.wallet";
const EVENTS_MAX = 300;
const ROLE_PAGES = { panel: "panel.html", approve: "approve.html" };

let port = null;
let n = 0;
let events = [];
let state = { conn: "connecting", why: "", ready: null, prompt: null, thinking: false, open: false };
let thinkTimer = null;
let approveWin = null;
const views = new Set();
const reads = new Set();

const nid = (p) => `${p}${++n}`;

/* ---------- display log (no secrets: only what the user already saw) ---------- */

const loaded = chrome.storage.session
    .get("events")
    .then((r) => { if (Array.isArray(r.events)) events = r.events; })
    .catch(() => { });

function saveEvents() {
    chrome.storage.session.set({ events }).catch(() => { });
}

function pushEvent(ev) {
    events.push(ev);
    if (events.length > EVENTS_MAX) events.splice(0, events.length - EVENTS_MAX);
    saveEvents();
    broadcast({ k: "event", ev });
}

function broadcast(msg, role) {
    for (const v of views) {
        if (role && v.role !== role) continue;
        try { v.port.postMessage(msg); } catch { /* view gone */ }
    }
}

function thinking(on) {
    clearTimeout(thinkTimer);
    if (on) thinkTimer = setTimeout(() => setState({ thinking: false }), 90000);
    setState({ thinking: on });
}

function setState(patch) {
    state = { ...state, ...patch };
    broadcast({ k: "state", state });
}

/* ---------- native host ---------- */

function toHost(obj) {
    if (!port) return false;
    try { port.postMessage(obj); return true; } catch { return false; }
}

function connect() {
    if (port) return;
    let p;
    try {
        p = chrome.runtime.connectNative(HOST);
    } catch (e) {
        setState({ conn: "down", why: String(e.message || e) });
        setTimeout(connect, 3000);
        return;
    }
    port = p;
    p.onMessage.addListener(onHost);
    p.onDisconnect.addListener(() => {
        const why = chrome.runtime.lastError?.message || "closed";
        port = null;
        const hadPrompt = !!state.prompt;
        reads.clear();
        setState({ conn: "down", why, ready: null, prompt: null, thinking: false, open: false });
        closeApprove();
        if (hadPrompt) pushEvent({ t: "host", m: { type: "notice", text: "The connection to the wallet closed, so the open approval ended. Nothing was sent." } });
        setTimeout(connect, 3000);
    });
    setState({ conn: "up", why: "" });
    toHost({ type: "hello", id: nid("h"), version: 1 });
}

function onHost(m) {
    if (!m || typeof m.type !== "string") return;
    // Menu reads answer the panel only: they are not part of the thread and don't touch the prompt state.
    if ((m.type === "done" || m.type === "notice") && reads.has(m.re)) {
        reads.delete(m.re);
        broadcast({ k: "read", re: m.re, m }, "panel");
        return;
    }
    if (m.type === "ready") {
        setState({ ready: m });
    } else if (m.type === "prompt") {
        setState({ prompt: { id: m.id, re: m.re, prompt: m.prompt, at: Date.now() } });
        pushEvent({ t: "host", m });
        openApprove();
    } else if (m.type === "done") {
        const closing = state.prompt && state.prompt.re === m.re;
        setState({ prompt: closing || state.prompt ? null : state.prompt, open: false });
        pushEvent({ t: "host", m });
        closeApprove();
    } else if (m.type === "idle") {
        thinking(false);
    } else if (m.type === "assistant" || m.type === "notice" || m.type === "submitted") {
        if (m.type === "submitted") setState({ open: true });
        if (m.type === "notice") thinking(false);
        pushEvent({ t: "host", m });
    }
}

/* ---------- approval window ---------- */

async function openApprove() {
    if (approveWin !== null) {
        chrome.windows.update(approveWin, { focused: true }).catch(() => { approveWin = null; openApprove(); });
        return;
    }
    try {
        const w = await chrome.windows.create({ url: chrome.runtime.getURL("approve.html"), type: "popup", width: 470, height: 780, focused: true });
        approveWin = w.id;
    } catch (e) {
        console.error(e);
    }
}

function closeApprove() {
    if (approveWin === null) return;
    const id = approveWin;
    approveWin = null;
    chrome.windows.remove(id).catch(() => { });
}

chrome.windows.onRemoved.addListener((id) => {
    if (id !== approveWin) return;
    approveWin = null;
    // Closing the window without answering is a decline; otherwise the engine waits ten minutes.
    if (state.prompt) {
        const p = state.prompt;
        toHost({ type: "answer", id: nid("a"), re: p.id, answer: { kind: "cancel" } });
        setState({ prompt: null });
        pushEvent({ t: "host", m: { type: "notice", text: "You closed the approval window, so it was declined." } });
    }
});

/* ---------- views ---------- */

function trusted(p) {
    const role = p.name;
    if (!(role in ROLE_PAGES)) return null;
    if (p.sender?.id !== chrome.runtime.id) return null;
    if (p.sender?.url !== chrome.runtime.getURL(ROLE_PAGES[role])) return null;
    return role;
}

chrome.runtime.onConnect.addListener(async (p) => {
    const role = trusted(p);
    if (!role) { p.disconnect(); return; }
    await loaded;
    const view = { port: p, role };
    views.add(view);
    p.onDisconnect.addListener(() => views.delete(view));
    p.onMessage.addListener((m) => onView(role, m));
    p.postMessage({ k: "snap", state, events: role === "panel" ? events : [] });
    connect();
});

function onView(role, m) {
    if (!m || typeof m.t !== "string") return;
    if (role === "panel") {
        if (m.t === "user_text" && typeof m.text === "string" && m.text.trim()) {
            const text = m.text.trim().slice(0, 4000);
            const files = Array.isArray(m.files)
                ? m.files.slice(0, 8).filter((f) => f && typeof f.filename === "string" && typeof f.content === "string")
                : [];
            const msg = { type: "user_text", id: nid("u"), text };
            if (files.length) msg.attachments = files.map((f) => ({ filename: f.filename, content: f.content }));
            if (!toHost(msg)) {
                pushEvent({ t: "host", m: { type: "notice", text: "Not connected to the wallet yet." } });
                return;
            }
            thinking(true);
            pushEvent({ t: "user", text, files: files.map((f) => f.filename) });
        } else if (m.t === "read" && typeof m.id === "string" && m.id.length < 40) {
            const id = nid("r");
            if (toHost({ type: "read", id, intent: m.intent, sections: m.sections, limit: m.limit })) {
                reads.add(id);
                broadcast({ k: "readid", tag: m.id, re: id }, "panel");
            }
        } else if (m.t === "action" && typeof m.action === "string" && m.args && typeof m.args === "object") {
            if (!toHost({ type: "action", id: nid("x"), action: m.action, args: m.args })) {
                pushEvent({ t: "host", m: { type: "notice", text: "Not connected to the wallet yet." } });
            }
        } else if (m.t === "review") {
            if (state.prompt) openApprove();
        } else if (m.t === "clear") {
            events = [];
            saveEvents();
            broadcast({ k: "snap", state, events }, "panel");
        }
    } else if (role === "approve") {
        if (m.t === "answer") {
            const p = state.prompt;
            if (!p || m.re !== p.id || !m.answer || typeof m.answer.kind !== "string") return;
            toHost({ type: "answer", id: nid("a"), re: p.id, answer: m.answer });
            setState({ prompt: null });
        }
    }
}

connect();
