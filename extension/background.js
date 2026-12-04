/* Service worker: owns the one native port, the conversations, and who may say what.
 *
 * - The side panel (role "panel") may send plain text and files, ask for fixed reads and menu actions, ask to see
 *   the open approval, and manage conversations (new, open, rename, pin, delete).
 * - The approval window (role "approve") is the only sender of `answer`, and only for the prompt that is open.
 * - Views are identified by their extension page URL, not by anything in the message.
 * - Conversations hold what the user already saw (messages, cards). Passwords, file contents and raw
 *   engine data are never stored here.
 */
chrome.sidePanel.setPanelBehavior({ openPanelOnActionClick: true }).catch(console.error);

const HOST = "com.ef.wallet";
const EVENTS_MAX = 300;
const HISTORY_TURNS = 10;
const S_KEY = "sessions_v1";
const SESSION_STARTED_KEY = "chat_session_started";
const ROLE_PAGES = { panel: "panel.html", approve: "approve.html" };
const PANEL_PROTOCOL = 2;

let port = null;
let n = 0;
let events = []; // the open conversation's display records
let sessions = { active: null, items: {} };
let state = { conn: "connecting", why: "", ready: null, prompt: null, thinking: false, open: false, steps: [] };
let thinkTimer = null;
let approveWin = null;
const views = new Set();
const reads = new Set();
const modelReads = new Map();
const setupActions = new Map();
let lastWindowCheck = Promise.resolve();
let startOnNextPanel = false;

const nid = (p) => `${p}${++n}`;
const busy = () => !!(state.thinking || state.open || state.prompt);

/* ---------- conversations (saved in this browser profile) ---------- */

function newId() {
    return (crypto.randomUUID && crypto.randomUUID()) || `s${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;
}

function makeSession() {
    const id = newId();
    const now = Date.now();
    sessions.items[id] = { id, title: "New chat", pinned: false, pinnedAt: 0, createdAt: now, updatedAt: now, preview: "" };
    sessions.active = id;
    events = [];
    return id;
}

const loaded = (async () => {
    let started = false;
    try {
        const [r, session] = await Promise.all([
            chrome.storage.local.get(S_KEY),
            chrome.storage.session.get(SESSION_STARTED_KEY),
        ]);
        if (r[S_KEY] && r[S_KEY].items) sessions = r[S_KEY];
        started = !!session[SESSION_STARTED_KEY];
    } catch { /* storage unavailable: start fresh */ }
    if (!sessions.active || !sessions.items[sessions.active]) makeSession();
    else {
        events = await loadEvents(sessions.active);
        // Session storage survives worker suspension, but clears on browser restart or extension reload.
        if (!started && events.length) makeSession();
    }
    try {
        await chrome.storage.local.set({ [S_KEY]: sessions, ["ev_" + sessions.active]: events });
        await chrome.storage.session.set({ [SESSION_STARTED_KEY]: true });
    } catch (e) { console.error(e); }
})();

async function loadEvents(id) {
    try {
        const r = await chrome.storage.local.get("ev_" + id);
        return Array.isArray(r["ev_" + id]) ? r["ev_" + id] : [];
    } catch { return []; }
}

let saveT = null;
function saveSoon() {
    clearTimeout(saveT);
    saveT = setTimeout(flush, 250);
}
async function flush() {
    clearTimeout(saveT);
    try {
        await chrome.storage.local.set({ [S_KEY]: sessions, ["ev_" + sessions.active]: events });
    } catch (e) { console.error(e); }
}

function sessionList() {
    return Object.values(sessions.items).sort((a, b) => b.updatedAt - a.updatedAt);
}
function sendSessions() {
    broadcast({ k: "sessions", active: sessions.active, list: sessionList() }, "panel");
}
function snapshot() {
    return { k: "snap", protocol: PANEL_PROTOCOL, state, events, sessions: { active: sessions.active, list: sessionList() } };
}

function history() {
    const out = [];
    for (const ev of events) {
        if (ev.t === "user") out.push({ role: "user", content: ev.text });
        else if (ev.t === "host" && ev.m.type === "assistant" && !ev.m.error) out.push({ role: "assistant", content: ev.m.text });
    }
    return out.slice(-HISTORY_TURNS);
}

function resetAssistant() {
    toHost({ type: "reset", id: nid("g"), history: history() });
}

async function openSession(id) {
    if (!sessions.items[id] || id === sessions.active) return;
    if (busy()) return toast("Finish the open request first.");
    await flush();
    sessions.active = id;
    events = await loadEvents(id);
    resetAssistant();
    await flush();
    broadcast(snapshot(), "panel");
}

async function newSession() {
    if (busy()) return toast("Finish the open request first.");
    const cur = sessions.items[sessions.active];
    if (cur && events.length === 0) return broadcast(snapshot(), "panel"); // already a blank chat
    await flush();
    makeSession();
    resetAssistant();
    await flush();
    broadcast(snapshot(), "panel");
}

async function deleteSession(id) {
    if (!sessions.items[id]) return;
    if (id === sessions.active && busy()) return toast("Finish the open request first.");
    delete sessions.items[id];
    try { await chrome.storage.local.remove("ev_" + id); } catch { /* ignore */ }
    if (id === sessions.active) {
        const next = sessionList()[0];
        if (next) {
            sessions.active = next.id;
            events = await loadEvents(next.id);
        } else {
            makeSession();
        }
        resetAssistant();
    }
    await flush();
    broadcast(snapshot(), "panel");
}

async function clearAll() {
    if (busy()) return toast("Finish the open request first.");
    try {
        const all = await chrome.storage.local.get(null);
        await chrome.storage.local.remove(Object.keys(all).filter((k) => k === S_KEY || k.startsWith("ev_")));
    } catch { /* ignore */ }
    sessions = { active: null, items: {} };
    makeSession();
    resetAssistant();
    await flush();
    broadcast(snapshot(), "panel");
}

function toast(text) {
    broadcast({ k: "toast", text }, "panel");
}

/* ---------- display log ---------- */

function pushEvent(ev) {
    events.push(ev);
    if (events.length > EVENTS_MAX) events.splice(0, events.length - EVENTS_MAX);
    const s = sessions.items[sessions.active];
    if (s) {
        s.updatedAt = Date.now();
        if (ev.t === "user") {
            if (s.title === "New chat") s.title = ev.text.replace(/\s+/g, " ").slice(0, 48);
            s.preview = ev.text.slice(0, 120);
        } else if (ev.t === "host" && ev.m.type === "assistant") {
            s.preview = ev.m.text.slice(0, 120);
        }
    }
    saveSoon();
    broadcast({ k: "event", ev }, "panel");
    sendSessions();
}

function broadcast(msg, role) {
    for (const v of views) {
        if (role && v.role !== role) continue;
        try { v.port.postMessage(msg); } catch { /* view gone */ }
    }
}

function thinking(on) {
    clearTimeout(thinkTimer);
    // A safety net only: the host's `idle` ends a turn. It restarts at every step, so a plan waiting
    // on approvals, or a local model still thinking, keeps the composer closed.
    if (on) thinkTimer = setTimeout(() => setState({ thinking: false, steps: [] }), 300000);
    setState({ thinking: on });
}

/** A provider URL may hold an API key in its path or query: keep only scheme://host[:port] (D125). */
function hideUrls(text) {
    return text.replace(/\b(https?:\/\/)([^\s/?#@]*@)?([^\s/?#]+)[^\s]*/gi, "$1$3");
}

function addStep(key) {
    if (!state.steps.includes(key)) setState({ steps: [...state.steps, key] });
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
        for (const target of modelReads.values()) {
            try { target.port.postMessage({ k: "model_settings", tag: target.tag, ok: false, message: "The wallet connection closed. Try again after it reconnects." }); } catch { /* panel closed */ }
        }
        modelReads.clear();
        for (const target of setupActions.values()) {
            try { target.port.postMessage({ k: "setup_action", tag: target.tag, ok: false, message: "The wallet connection closed before the network change completed." }); } catch { /* panel closed */ }
        }
        setupActions.clear();
        setState({ conn: "down", why, ready: null, prompt: null, thinking: false, open: false, steps: [] });
        closeApprove();
        if (hadPrompt) pushEvent({ t: "host", m: { type: "notice", text: "The connection to the wallet closed, so the open approval ended. Nothing was sent." } });
        setTimeout(connect, 3000);
    });
    setState({ conn: "up", why: "" });
    toHost({ type: "hello", id: nid("h"), version: 1 });
}

function onHost(m) {
    if (!m || typeof m.type !== "string") return;
    if ((m.type === "model_settings" || m.type === "notice") && modelReads.has(m.re)) {
        const target = modelReads.get(m.re);
        modelReads.delete(m.re);
        const message = m.type === "notice" ? "The installed wallet host doesn't support model settings. Rebuild and register the current host, then reload the extension." : m.message;
        try { target.port.postMessage({ k: "model_settings", tag: target.tag, ok: m.type === "model_settings" && m.ok, settings: m.settings, message }); } catch { /* panel closed */ }
        return;
    }
    if (m.type === "submitted" && setupActions.has(m.re) && typeof m.id === "string") {
        const target = setupActions.get(m.re);
        setupActions.delete(m.re);
        setupActions.set(m.id, target);
        try { target.port.postMessage({ k: "setup_progress", tag: target.tag, message: "Waiting for the wallet. If a confirmation window opens, approve or decline the network change there." }); } catch { /* panel closed */ }
    }
    if (m.type === "prompt" && setupActions.has(m.re)) {
        const target = setupActions.get(m.re);
        try { target.port.postMessage({ k: "setup_progress", tag: target.tag, message: "Confirm the network change in the wallet approval window." }); } catch { /* panel closed */ }
    }
    if ((m.type === "done" || m.type === "notice") && setupActions.has(m.re)) {
        const target = setupActions.get(m.re);
        setupActions.delete(m.re);
        try { target.port.postMessage({ k: "setup_action", tag: target.tag, ok: m.type === "done" && m.ok, message: m.message || m.text }); } catch { /* panel closed */ }
    }
    // Menu reads answer the panel only: they are not part of the thread and don't touch the prompt state.
    if ((m.type === "done" || m.type === "notice") && reads.has(m.re)) {
        reads.delete(m.re);
        broadcast({ k: "read", re: m.re, m }, "panel");
        return;
    }
    if (m.type === "ready") {
        setState({ ready: m });
    } else if (m.type === "stage") {
        if (m.stage === "context" || m.stage === "model") addStep(m.stage);
    } else if (m.type === "prompt") {
        if (state.thinking) thinking(true);
        // `origin`: the engine's own line when an external agent asked (policy engine D201).
        const origin = typeof m.origin === "string" ? m.origin.slice(0, 120) : null;
        setState({ prompt: { id: m.id, re: m.re, prompt: m.prompt, origin, at: Date.now() } });
        pushEvent({ t: "host", m });
        openApprove();
    } else if (m.type === "done") {
        if (state.thinking) thinking(true);
        const closing = state.prompt && state.prompt.re === m.re;
        setState({ prompt: closing || state.prompt ? null : state.prompt, open: false, steps: [] });
        pushEvent({ t: "host", m });
        closeApprove();
    } else if (m.type === "idle") {
        thinking(false);
        if (!state.open) setState({ steps: [] });
    } else if (m.type === "assistant" || m.type === "notice" || m.type === "submitted" || m.type === "networks") {
        if (m.type === "submitted") {
            if (state.thinking) thinking(true);
            setState({ open: true });
            addStep("sub:" + (m.intent || "request"));
        }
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
    // Chrome can keep running in the background after its last window closes.
    // Treat reopening a normal window as a new browser session in that case too.
    lastWindowCheck = lastWindowCheck.then(async () => {
        const windows = await chrome.windows.getAll({ windowTypes: ["normal"] });
        if (windows.length === 0) {
            startOnNextPanel = true;
            await chrome.storage.session.remove(SESSION_STARTED_KEY);
        }
    }).catch(console.error);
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
    await lastWindowCheck;
    if (role === "panel" && startOnNextPanel && !busy()) {
        await newSession();
        await chrome.storage.session.set({ [SESSION_STARTED_KEY]: true });
        startOnNextPanel = false;
    }
    const view = { port: p, role };
    views.add(view);
    p.onDisconnect.addListener(() => views.delete(view));
    p.onMessage.addListener((m) => onView(role, m, p));
    p.postMessage(role === "panel" ? snapshot() : { k: "snap", state, events: [], sessions: null });
    connect();
});

function cleanTitle(t) {
    return typeof t === "string" ? t.replace(/\s+/g, " ").trim().slice(0, 80) : "";
}

function onView(role, m, source) {
    if (!m || typeof m.t !== "string") return;
    if (role === "panel") {
        if (m.t === "setup_network" && typeof m.id === "string" && ["sepolia", "ephemery", "hoodi", "anvil"].includes(m.network)) {
            if (busy()) return source.postMessage({ k: "setup_action", tag: m.id, ok: false, message: "Finish the open request first." });
            const id = nid("x");
            setupActions.set(id, { port: source, tag: m.id });
            if (!toHost({ type: "action", id, action: "network_use", args: { network: m.network } })) {
                setupActions.delete(id);
                source.postMessage({ k: "setup_action", tag: m.id, ok: false, message: "Not connected to the wallet." });
            }
        } else if (m.t === "zk_fund" || m.t === "zk_setup" || m.t === "zk_manage") {
            if (busy()) return pushEvent({t:"host",m:{type:"notice",text:"Finish the open request first."}});
            if (!toHost({type:m.t,id:nid("z"),operation:m.operation,amount:m.amount,destination:m.destination})) pushEvent({t:"host",m:{type:"notice",text:"Wallet disconnected."}});
        } else if (["model_get","model_set","model_tor","zk_status","zk_start","zk_stop"].includes(m.t) && typeof m.id === "string" && m.id.length < 40) {
            if (["model_set", "model_tor"].includes(m.t) && busy()) return source.postMessage({ k: "model_settings", tag: m.id, ok: false, message: "Finish the open request first." });
            const id = nid("m");
            const msg = { type: m.t, id };
            if (m.t === "model_tor") {
                if (typeof m.on !== "boolean") return source.postMessage({ k: "model_settings", tag: m.id, ok: false, message: "Choose On or Off for Model Tor." });
                msg.on = m.on;
            }
            if (m.t === "model_set") for (const k of ["role", "provider", "model", "url", "key"]) {
                if (typeof m[k] === "string") msg[k] = m[k];
            }
            modelReads.set(id, { port: source, tag: m.id });
            if (!toHost(msg)) {
                modelReads.delete(id);
                source.postMessage({ k: "model_settings", tag: m.id, ok: false, message: "Not connected to the wallet." });
            }
        } else if ((m.t === "user_text" || m.t === "zk_turn") && typeof m.text === "string" && m.text.trim()) {
            const text = m.text.trim().slice(0, 4000);
            const files = Array.isArray(m.files)
                ? m.files.slice(0, 8).filter((f) => f && typeof f.filename === "string" && typeof f.content === "string")
                : [];
            const msg = { type: m.t, id: nid("u"), text };
            if (m.segments !== undefined) {
                msg.segments = m.segments;
                // Older hosts understand only the whole-message provenance flag.
                msg.pasted = Array.isArray(m.segments) && m.segments.some(s => s?.kind === "paste");
            }
            if (m.safety !== undefined) msg.safety = m.safety;
            if (typeof m.fallback_model === "string") msg.fallback_model = m.fallback_model;
            if (typeof m.wallet === "string" && m.wallet.length <= 32) msg.wallet = m.wallet;
            if (files.length) msg.attachments = files.map((f) => ({ filename: f.filename, content: f.content, private: f.private === true }));
            if (!toHost(msg)) {
                pushEvent({ t: "host", m: { type: "notice", text: "Not connected to the wallet yet." } });
                return;
            }
            setState({ steps: [] });
            thinking(true);
            pushEvent({ t: "user", text: hideUrls(text), files: files.map((f) => f.filename), n: typeof m.n === "number" ? m.n : undefined });
        } else if (m.t === "read" && typeof m.id === "string" && m.id.length < 40) {
            const id = nid("r");
            const request = m.query ? {type:"query", id, query:m.query} : { type: "read", id, intent: m.intent, sections: m.sections, limit: m.limit };
            if (toHost(request)) {
                reads.add(id);
                broadcast({ k: "readid", tag: m.id, re: id }, "panel");
            }
        } else if (m.t === "action" && typeof m.action === "string" && m.args && typeof m.args === "object") {
            setState({ steps: [] });
            if (!toHost({ type: "action", id: nid("x"), action: m.action, args: m.args })) {
                pushEvent({ t: "host", m: { type: "notice", text: "Not connected to the wallet yet." } });
            }
        } else if (m.t === "admin" && m.op && typeof m.op === "object" && typeof m.op.op === "string") {
            // Admin ops go to the engine as they are (D123); its prompts open the approval window.
            setState({ steps: [] });
            if (!toHost({ type: "admin", id: nid("x"), op: m.op })) {
                pushEvent({ t: "host", m: { type: "notice", text: "Not connected to the wallet yet." } });
            }
        } else if (m.t === "review") {
            if (state.prompt) openApprove();
        } else if (m.t === "s_new") {
            newSession();
        } else if (m.t === "s_open" && typeof m.id === "string") {
            openSession(m.id);
        } else if (m.t === "s_rename" && typeof m.id === "string") {
            const s = sessions.items[m.id];
            const title = cleanTitle(m.title);
            if (s && title) { s.title = title; saveSoon(); sendSessions(); }
        } else if (m.t === "s_pin" && typeof m.id === "string") {
            const s = sessions.items[m.id];
            if (s) { s.pinned = !!m.pinned; s.pinnedAt = s.pinned ? Date.now() : 0; saveSoon(); sendSessions(); }
        } else if (m.t === "s_delete" && typeof m.id === "string") {
            deleteSession(m.id);
        } else if (m.t === "s_clear_all") {
            clearAll();
        }
    } else if (role === "approve") {
        if (m.t === "answer") {
            const p = state.prompt;
            if (!p || m.re !== p.id || !m.answer || typeof m.answer.kind !== "string") return;
            toHost({ type: "answer", id: nid("a"), re: p.id, answer: m.answer });
            const approving = p.prompt.kind === "approve" && (m.answer.kind === "secret" || m.answer.kind === "approve");
            const declining = m.answer.kind === "cancel" || m.answer.kind === "no";
            const extra = approving ? "send" : declining ? "close" : null;
            setState({ prompt: null, steps: extra && !state.steps.includes(extra) ? [...state.steps, extra] : state.steps });
        }
    }
}

connect();
