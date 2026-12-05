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

chrome.runtime.onMessage.addListener((message, sender, reply) => {
    if (message?.type !== "open_wallet_panel" || Object.keys(message).length !== 1) return;
    const windowId = sender.tab?.windowId;
    if (sender.id !== chrome.runtime.id || sender.frameId !== 0
        || sender.origin !== "http://localhost:4321" || !Number.isInteger(windowId)) return;
    if (sender.url?.split(/[?#]/, 1)[0] !== "http://localhost:4321/demo/") return;

    // Open before any await to preserve Chrome's user gesture.
    if (!chrome.sidePanel.open) {
        reply({ ok: false });
        return;
    }
    chrome.sidePanel.open({ windowId }).then(
        () => reply({ ok: true }),
        () => reply({ ok: false }),
    );
    return true;
});

const HOST = "com.ef.wallet";
const EVENTS_MAX = 300;
const HISTORY_TURNS = 10;
const S_KEY = "sessions_v1";
const SESSION_STARTED_KEY = "chat_session_started";
const ROLE_PAGES = { panel: "panel.html", approve: "approve.html" };
const PANEL_PROTOCOL = 3;
const PRIVACY_KEY = "extension_privacy";
const PRIVACY_MODES = ["regular", "enhanced", "maximum"];

let port = null;
let n = 0;
let events = []; // the open conversation's display records
let sessions = { active: null, items: {} };
let state = { conn: "connecting", why: "", ready: null, prompt: null, thinking: false, open: false, steps: [] };
let thinkTimer = null;
let activeTurn = null;
let approveWin = null;
let approveOpening = null;
const panelBounds = new Map();
const views = new Set();
const reads = new Set();
const modelReads = new Map();
const setupActions = new Map();
const privacyRequests = new Map();
let privacyRecord = {};
let privacyChanging = false;
let privacyTarget = null;
let privacyError = "";
let lastWindowCheck = Promise.resolve();
let startOnNextPanel = false;

const nid = (p) => `${p}${++n}`;
const busy = () => !!(state.thinking || state.open || state.prompt || privacyChanging);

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
            chrome.storage.local.get([S_KEY, PRIVACY_KEY]),
            chrome.storage.session.get(SESSION_STARTED_KEY),
        ]);
        if (r[S_KEY] && r[S_KEY].items) sessions = r[S_KEY];
        privacyRecord = r[PRIVACY_KEY] || {};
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
    if (on) thinkTimer = setTimeout(() => {
        activeTurn = null;
        setState({ thinking: false, steps: [], cancellable: false, cancelling: false });
    }, 300000);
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

function publishPrivacy() {
    const { mode, pending } = privacyRecord;
    const chain = state.ready?.tor ?? null;
    const target = mode === "regular" ? false : true;
    const mismatch = !!mode && chain !== target;
    setState({ privacy: { mode, pending, chain, model: chain, changing: privacyChanging, target: privacyTarget,
        blocked: privacyChanging || !!pending || mismatch, error: privacyError } });
}

function privacyRequest(message) {
    return new Promise((resolve, reject) => {
        const id = nid("p");
        const timer = setTimeout(() => {
            privacyRequests.delete(request.id);
            reject(Error("The wallet did not finish the privacy change. Check Privacy and try again."));
        }, message.type === "action" ? 660000 : 20000);
        const request = { id, resolve, reject, timer, action: message.type === "action" };
        privacyRequests.set(id, request);
        if (!toHost({ ...message, id })) {
            privacyRequests.delete(id);
            clearTimeout(timer);
            reject(Error("Connect to the wallet to change privacy mode."));
        }
    });
}

async function changePrivacy(mode) {
    if (!state.ready) return toast("Connect to the wallet to change privacy mode.");
    if (typeof state.ready.tor !== "boolean") return toast("Update the wallet companion to change privacy modes.");
    if (busy()) return toast("Finish the open request before changing privacy mode.");
    privacyChanging = true;
    privacyTarget = mode;
    privacyError = "";
    publishPrivacy();
    const previous = privacyRecord;
    const on = mode !== "regular";
    try {
        const pending = { ...previous, pending: mode };
        await chrome.storage.local.set({ [PRIVACY_KEY]: pending });
        privacyRecord = pending;
        if (!state.ready) throw Error("The wallet disconnected. Reconnect and retry the privacy change.");
        if (state.ready.tor !== on) {
            const result = await privacyRequest({ type: "action", action: "chain_tor", args: { on } });
            if (!result.ok) {
                await chrome.storage.local.set({ [PRIVACY_KEY]: previous });
                privacyRecord = previous;
                throw Error(result.message || result.text || "The privacy change was declined.");
            }
            if (!state.ready) throw Error("The wallet disconnected. Reconnect and retry the privacy change.");
            state = { ...state, ready: { ...state.ready, tor: on } };
        }
        if (state.ready?.tor !== on) throw Error("Chain routing changed. Retry the privacy change.");
        await chrome.storage.local.set({ [PRIVACY_KEY]: { mode } });
        privacyRecord = { mode };
    } catch (error) {
        privacyError = error.message;
    } finally {
        privacyChanging = false;
        privacyTarget = null;
        publishPrivacy();
    }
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
        activeTurn = null;
        clearTimeout(thinkTimer);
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
        for (const request of privacyRequests.values()) {
            clearTimeout(request.timer);
            request.reject(Error("The wallet disconnected. Reconnect and retry the privacy change."));
        }
        privacyRequests.clear();
        setState({ conn: "down", why, ready: null, prompt: null, thinking: false, open: false, steps: [], cancellable: false, cancelling: false });
        publishPrivacy();
        closeApprove();
        if (hadPrompt) pushEvent({ t: "host", m: { type: "notice", text: "The connection to the wallet closed, so the open approval ended. Nothing was sent." } });
        setTimeout(connect, 3000);
    });
    setState({ conn: "up", why: "" });
    toHost({ type: "hello", id: nid("h"), version: 1 });
}

function onHost(m) {
    if (!m || typeof m.type !== "string") return;
    const privacy = privacyRequests.get(m.re);
    if (privacy && privacy.action && m.type === "submitted" && typeof m.id === "string") {
        privacyRequests.delete(m.re);
        privacy.id = m.id;
        privacyRequests.set(m.id, privacy);
    } else if (privacy && (m.type === "notice" || m.type === (privacy.action ? "done" : "model_settings"))) {
        privacyRequests.delete(m.re);
        clearTimeout(privacy.timer);
        privacy.resolve(m);
        if (!privacy.action) return;
    }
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
        const first = !state.ready;
        setState({ ready: m });
        publishPrivacy();
        if (first) loaded.then(publishPrivacy);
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
    } else if (m.type === "turn_state") {
        if (activeTurn === m.re) setState({ cancellable: m.cancellable === true });
    } else if (m.type === "turn_cancel_rejected") {
        if (activeTurn === m.re && state.cancelling) setState({ cancelling: false });
    } else if (m.type === "idle") {
        if (m.re !== activeTurn) return;
        activeTurn = null;
        setState({ cancellable: false, cancelling: false });
        thinking(false);
        if (!state.open) setState({ steps: [] });
        if (m.cancelled === true) pushEvent({ t: "host", m: { type: "notice", text: "Request cancelled." } });
    } else if (m.type === "assistant" || m.type === "notice" || m.type === "submitted" || m.type === "networks") {
        if (m.type === "submitted") {
            if (state.thinking) thinking(true);
            setState({ open: true });
            addStep("sub:" + (m.intent || "request"));
        }
        if (m.type === "notice" && (!activeTurn || m.re === activeTurn)) {
            activeTurn = null;
            setState({ cancellable: false, cancelling: false });
            thinking(false);
        }
        pushEvent({ t: "host", m });
    }
}

/* ---------- approval window ---------- */

function approvalPlacement(browser, panel, side) {
    const target = { width: 420, height: 640 };
    const valid = rect => rect && [rect.left, rect.top, rect.width, rect.height].every(Number.isFinite)
        && rect.width > 0 && rect.height > 0;
    if (!valid(browser)) return target;
    const work = valid(panel?.work) ? panel.work : browser;
    const inset = 8, gap = 16;
    const width = Math.round(Math.min(target.width, Math.max(1, work.width - 2 * inset)));
    const height = Math.round(Math.min(target.height, Math.max(1, work.height - 2 * inset)));
    const reserved = Math.min(browser.width, (panel?.panelWidth || 400) + inset);
    const left = side === "left"
        ? browser.left + reserved + gap
        : browser.left + browser.width - reserved - gap - width;
    const clamp = (value, start, size, extent) =>
        Math.round(Math.max(start + inset, Math.min(value, start + size - extent - inset)));
    return {
        width, height,
        left: clamp(left, work.left, work.width, width),
        top: clamp(browser.top + (browser.height - height) / 2, work.top, work.height, height),
    };
}

async function approvalBounds() {
    try {
        const browser = await chrome.windows.getLastFocused({ windowTypes: ["normal"] });
        const panel = Array.from(panelBounds.values()).reverse().find(p => p.windowId === browser?.id);
        const layout = await chrome.sidePanel.getLayout?.().catch(() => null);
        return approvalPlacement(browser, panel, layout?.side);
    } catch {
        return approvalPlacement();
    }
}

async function openApprove() {
    if (approveWin !== null) {
        const id = approveWin;
        try {
            await chrome.windows.update(id, { focused: true });
        } catch {
            if (approveWin === id) approveWin = null;
            if (state.prompt) return openApprove();
        }
        return;
    }
    if (approveOpening) return approveOpening;
    approveOpening = (async () => {
        try {
            const bounds = await approvalBounds();
            if (!state.prompt) return;
            const w = await chrome.windows.create({ url: chrome.runtime.getURL("approve.html"), type: "popup", ...bounds, focused: true });
            if (w?.id == null) return;
            if (state.prompt) approveWin = w.id;
            else await chrome.windows.remove(w.id);
        } catch (e) {
            console.error(e);
        }
    })();
    try { await approveOpening; }
    finally { approveOpening = null; }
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
    p.onDisconnect.addListener(() => {
        views.delete(view);
        panelBounds.delete(p);
    });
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
        if (m.t === "panel_bounds") {
            if (Number.isInteger(m.windowId) && Number.isFinite(m.panelWidth) && m.panelWidth > 0) {
                panelBounds.delete(source);
                panelBounds.set(source, { windowId: m.windowId, panelWidth: m.panelWidth, work: m.work });
            }
            return;
        }
        if (m.t === "privacy_get") return publishPrivacy();
        if (m.t === "privacy_set" && PRIVACY_MODES.includes(m.mode)) return changePrivacy(m.mode);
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
        } else if (["model_get","model_set","zk_status","zk_start","zk_stop"].includes(m.t) && typeof m.id === "string" && m.id.length < 40) {
            if ((m.t === "model_set" && busy()) || (privacyChanging && m.t !== "model_get")) {
                return source.postMessage({ k: "model_settings", tag: m.id, ok: false, message: "Finish the open request first." });
            }
            const id = nid("m");
            const msg = { type: m.t, id };
            if (m.t === "model_set") for (const k of ["role", "provider", "model", "url", "key"]) {
                if (typeof m[k] === "string") msg[k] = m[k];
            }
            modelReads.set(id, { port: source, tag: m.id });
            if (!toHost(msg)) {
                modelReads.delete(id);
                source.postMessage({ k: "model_settings", tag: m.id, ok: false, message: "Not connected to the wallet." });
            }
        } else if (m.t === "cancel_turn") {
            if (activeTurn && state.cancellable && !state.cancelling && !state.open && !state.prompt &&
                toHost({ type: "cancel_turn", id: nid("u"), re: activeTurn })) setState({ cancelling: true });
        } else if ((m.t === "user_text" || m.t === "zk_turn") && typeof m.text === "string" && m.text.trim()) {
            if (busy()) return toast("Finish the open request first.");
            if (state.privacy?.blocked || privacyRecord.pending) return toast("Finish applying a privacy mode before sending a message.");
            const text = m.text.trim().slice(0, 4000);
            const files = Array.isArray(m.files)
                ? m.files.slice(0, 8).filter((f) => f && typeof f.filename === "string" && typeof f.content === "string")
                : [];
            const type = privacyRecord.mode ? (privacyRecord.mode === "maximum" ? "zk_turn" : "user_text") : m.t;
            const msg = { type, id: nid("u"), text };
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
            activeTurn = msg.id;
            setState({ steps: [], cancellable: false, cancelling: false });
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
            if (m.action === "chain_tor" || privacyChanging) return toast("Use the Privacy panel to finish changing modes.");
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
