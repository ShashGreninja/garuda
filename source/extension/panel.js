/* The chat. It draws what the worker sends and sends plain text, files, fixed reads and menu actions.
   It never builds an engine request, never sees a password and never calls a model. */

const thread = $("thread");
const scroller = $("scroller");
const ta = $("ask");
const themeMedia = matchMedia("(prefers-color-scheme: dark)");
let link = null;
let state = { conn: "connecting", ready: null, prompt: null, thinking: false, open: false, steps: [] };
let eventCount = 0;
let lastUser = "";
let pendingText = null;
let pendingN = 0;
let sayN = 0;
let workingOpen = true;
let balances = [];
let panelProtocol = null;
const shows = new Map();
const promptCards = new Map();

const chatBusy = () => !!(state.thinking || state.open || state.prompt);

/* ---------- connection to the worker ---------- */

function connectWorker() {
    link = chrome.runtime.connect({ name: "panel" });
    link.onMessage.addListener((m) => {
        if (m.k === "snap") {
            panelProtocol = m.protocol || 0;
            state = m.state;
            sess = m.sessions;
            renderAll(m.events);
            reportPanelBounds();
        } else if (m.k === "state") {
            state = m.state;
            renderState();
        } else if (m.k === "sessions") {
            sess = { active: m.active, list: m.list };
            renderTitle();
            if (appEl.dataset.sidebar === "open") renderSidebar();
        } else if (m.k === "event") {
            apply(m.ev, false);
        } else if (m.k === "readid") {
            onReadId(m);
        } else if (m.k === "read") {
            onReadDone(m);
        } else if (m.k === "model_settings") {
            onModelSettings(m);
        } else if (m.k === "setup_action") {
            onSetupAction(m);
        } else if (m.k === "setup_progress") {
            onSetupProgress(m);
        } else if (m.k === "toast") {
            toastMsg(m.text);
        }
    });
    link.onDisconnect.addListener(() => {
        link = null;
        state = { ...state, conn: "down" };
        renderState();
        setTimeout(connectWorker, 1000);
    });
}

async function reportPanelBounds() {
    const connection = link;
    if (!connection) return;
    try {
        const { id } = await chrome.windows.getCurrent();
        if (link !== connection) return;
        connection.postMessage({
            t: "panel_bounds", windowId: id, panelWidth: innerWidth,
            work: { left: screen.availLeft, top: screen.availTop, width: screen.availWidth, height: screen.availHeight },
        });
    } catch { /* The worker can position the popup from the browser window alone. */ }
}

window.addEventListener("resize", reportPanelBounds);
window.addEventListener("focus", reportPanelBounds);

function say(text, files, segments) {
    if (!link) return;
    if (!routingPrefsLoaded) return toastMsg("Waiting for saved inference settings. Reopen the panel if settings failed to load.");
    if (state.privacy?.blocked) return toastMsg("Finish applying a privacy mode before sending a message.");
    const m = { t: "user_text", text, n: ++sayN };
    m.safety = filteringLevel();
    if (extensionPrefs.zkapi === true) m.t = "zk_turn";
    if (extensionPrefs.fallbackModel) m.fallback_model = extensionPrefs.fallbackModel;
    if (segments) m.segments = segments;
    const w = currentWallet();
    if (w) m.wallet = w;
    if (files && files.length) m.files = files.map((f) => ({ filename: f.filename, content: f.content, private: f.private === true }));
    link.postMessage(m);
}

function newChat() {
    if (!link) return;
    if (chatBusy()) return toastMsg("Finish the open request first.");
    link.postMessage({ t: "s_new" });
}

/* ---------- rendering the whole conversation ---------- */

function renderAll(events) {
    thread.replaceChildren();
    shows.clear();
    promptCards.clear();
    eventCount = 0;
    lastUser = "";
    for (const ev of events) apply(ev, true);
    for (const re of [...promptCards.keys()]) {
        if (!state.prompt || state.prompt.re !== re) settlePromptCard(re, "ended");
    }
    renderTitle();
    renderState();
    if (!eventCount) showWelcome();
    scrollToBottom(false);
    if (appEl.dataset.sidebar === "open") renderSidebar();
}

function renderTitle() {
    const s = sess && sess.list.find((x) => x.id === sess.active);
    $("title").textContent = s ? s.title : "New chat";
}

/* ---------- header, wallet bar, banners, composer state ---------- */

function renderState() {
    const up = state.conn === "up";
    const r = state.ready;
    const ctx = $("ctx");
    ctx.replaceChildren();
    if (r) {
        const net = el("button", "tag testnet net-btn");
        net.type = "button";
        net.title = `chain ${r.chain_id}, provider ${r.rpc}. Click to switch network or provider.`;
        net.setAttribute("aria-haspopup", "menu");
        net.append(document.createTextNode(`${r.network} · ${r.rpc}`), icon("chevdown", 12));
        net.onclick = () => networkMenu(net);
        ctx.append(net);
        ctx.append(walletPicker());
    }
    const conn = el("span", "tag " + (up && r ? "ok" : state.conn === "connecting" ? "" : "bad"));
    conn.append(el("span", "dot"), document.createTextNode(up && r ? "Connected" : state.conn === "connecting" ? "Connecting" : "Disconnected"));
    conn.title = state.why || "";
    ctx.append(conn);

    const down = $("down");
    down.hidden = up && !!r;
    if (!down.hidden) {
        const why = state.why ? ` (${state.why})` : "";
        down.textContent = state.conn === "connecting"
            ? "Connecting to your wallet…"
            : `Can't reach your wallet${why}. Start the engine (bash scripts/demo.sh in WSL), then reload the extension. The host's log is ~/.local/state/ef-wallet/wallet-host.log in WSL.`;
    }
    $("needs").hidden = !state.prompt;
    if (state.prompt) $("needsText").textContent = "Something is waiting for you";

    const blocked = !up || !r || chatBusy() || pendingText !== null;
    $("send").disabled = blocked || !!state.privacy?.blocked;
    $("attachBtn").disabled = blocked || !!state.privacy?.blocked;
    for (const c of $("chips").children) c.disabled = blocked;
    ta.placeholder = state.prompt ? "Answer the open approval first" : state.privacy?.blocked ? "Finish applying a mode in Privacy" : state.thinking || state.open ? "Working on it…" : "Pay parth 0.01 for rent";
    $("send").dataset.tip = blocked ? "Wait for the current request" : "Send";
    $("chips").hidden = !eventCount;
    renderWorking();
    if (r && !state.prompt) loadBalance();
    refreshSetup();
    refreshPrivacyPanel();
}

/* ---------- network and provider switcher ---------- */

function networkMenu(anchor) {
    const old = document.getElementById("netMenu");
    if (old) { old.remove(); return; }
    const r = state.ready;
    if (!r) return;
    const nets = Array.isArray(r.networks) && r.networks.length ? r.networks : NETS.map((n) => ({ name: n, rpc: n === r.network ? r.rpc : "", rpcs: [] }));
    const m = el("div", "ctx-menu");
    m.id = "netMenu";
    m.setAttribute("role", "menu");
    const close = () => { m.remove(); document.removeEventListener("pointerdown", away, true); document.removeEventListener("keydown", esc, true); };
    const away = (e) => { if (!m.contains(e.target) && e.target !== anchor) close(); };
    const esc = (e) => { if (e.key === "Escape") close(); };
    const pick = (network, rpc) => {
        close();
        if (chatBusy()) return toastMsg("Finish the open request first, then try again.");
        link.postMessage({ t: "action", action: "network_use", args: rpc ? { network, rpc } : { network } });
    };
    for (const n of nets) {
        const rpcs = Array.isArray(n.rpcs) ? n.rpcs : [];
        const group = el("div", "net-group");
        const row = el("button", "net-row");
        row.type = "button";
        row.setAttribute("role", "menuitem");
        const isCur = n.name === r.network;
        row.append(el("span", "grow", n.name + (isCur ? " (current)" : "")));
        if (rpcs.length > 1) {
            row.setAttribute("aria-expanded", "false");
            row.append(icon("chevdown", 12));
            const sub = el("div", "net-sub");
            for (const p of rpcs) {
                const cur = isCur && p === r.rpc;
                const b = el("button", "", p + (cur ? " (current)" : ""));
                b.type = "button";
                b.setAttribute("role", "menuitem");
                b.disabled = cur;
                b.onclick = () => pick(n.name, p);
                sub.append(b);
            }
            const place = () => {
                sub.classList.remove("flip");
                if (sub.getBoundingClientRect().right > innerWidth - 4) sub.classList.add("flip");
            };
            group.addEventListener("mouseenter", () => { sub.style.display = "block"; place(); sub.style.display = ""; });
            row.onclick = () => {
                const open = group.dataset.open !== "true";
                group.dataset.open = String(open);
                row.setAttribute("aria-expanded", String(open));
                if (open) place();
            };
            group.append(row, sub);
        } else {
            row.disabled = isCur;
            row.onclick = () => pick(n.name, rpcs[0]);
            group.append(row);
        }
        m.append(group);
    }
    const rc = anchor.getBoundingClientRect();
    m.style.left = Math.max(8, Math.min(rc.left, innerWidth - 220)) + "px";
    m.style.top = rc.bottom + 4 + "px";
    document.body.append(m);
    document.addEventListener("pointerdown", away, true);
    document.addEventListener("keydown", esc, true);
}

/* ---------- what the assistant is doing, from the real stages of the request ---------- */

const STEP_LABEL = {
    start: "Working on your request",
    context: "Reading your saved wallets, payees and tags",
    model: "Understanding your request",
    "sub:pay": "Your wallet is checking the payment: payee, caps and policy",
    "sub:recurring": "Your wallet is checking the recurring payment",
    "sub:status": "Reading your wallet data",
    "sub:history": "Reading your payment history",
    "sub:insight": "Working out the answer from your payment history",
    "sub:activity": "Checking the chain for your transfers",
    "sub:sequence": "Your wallet is checking each step, in order",
    "sub:config": "Your wallet is checking the change",
    "sub:request": "Your wallet is checking the payment request",
    "sub:wallet": "Preparing to add the wallet",
    "sub:network": "Your wallet is checking the network change",
    prompt: "Waiting for your approval",
    send: "Signing and sending your approved payment",
    close: "Closing the request",
};

function stepLabel(k) {
    if (STEP_LABEL[k]) return STEP_LABEL[k];
    if (k.startsWith("sub:admin:")) return `Your wallet is handling “${k.slice(10).replace(/_/g, " ")}”`;
    if (k.startsWith("sub:read:")) return "Reading your wallet data";
    return k.startsWith("sub:") ? "Your wallet is checking the request" : "Working";
}

function renderWorking() {
    let w = document.getElementById("working");
    if (!chatBusy()) { if (w) w.remove(); return; }
    const keys = state.steps.length ? [...state.steps] : ["start"];
    if (state.prompt) keys.push("prompt");
    if (!w) {
        w = el("div", "msg working");
        w.id = "working";
    }
    w.dataset.open = String(workingOpen);
    w.replaceChildren();
    const head = el("button", "working-head");
    head.type = "button";
    head.setAttribute("aria-expanded", String(workingOpen));
    head.append(state.prompt ? el("span", "pause") : el("span", "spin"), el("span", "grow", workingOpen ? "Working on this" : stepLabel(keys[keys.length - 1])));
    const chev = icon("chevdown", 16);
    chev.classList.add("chev");
    head.append(chev);
    head.onclick = () => { workingOpen = !workingOpen; renderWorking(); };
    const ul = el("ul", "steps");
    keys.forEach((k, i) => {
        const last = i === keys.length - 1;
        const li = el("li", last ? "now" : "");
        const mark = el("span", "ring");
        if (last) mark.append(state.prompt ? el("span", "pause") : el("span", "spin"));
        else { const t = icon("check", 14); t.classList.add("tick"); mark.append(t); }
        li.append(mark, document.createTextNode(stepLabel(k)));
        ul.append(li);
    });
    w.append(head, ul);
    thread.append(w);
    if (nearBottom()) scrollToBottom(true);
}

/* ---------- welcome ---------- */

const GREETINGS = [
    ["Welcome back.", "What would you like to explore today?"],
    ["Good to have you back.", "Your wallet assistant is ready."],
    ["What can I help you with today?", "Ask in plain words. Your wallet checks every payment."],
];

const SUGGESTIONS = [
    ["history", "Recent payments", "Your last 10", { send: "Show my last 10 payments" }],
    ["send2", "Prepare a payment", "Name, amount and a tag", { fill: "Pay ", at: 4 }],
    ["down", "Request money", "Ask someone to pay you", { fill: "Ask  to pay me  ETH", at: 4 }],
    ["plus", "Add a payee", "Save a name and address", { fill: "Add payee  with address ", at: 10 }],
    ["clip", "Attach an invoice", "To a payment you make", { attach: true, fill: "Pay  for this invoice", at: 4 }],
];

function showWelcome() {
    if (document.getElementById("welcome")) return;
    const seed = sess && sess.active ? [...sess.active].reduce((a, c) => a + c.charCodeAt(0), 0) : 0;
    const [h, p] = GREETINGS[seed % GREETINGS.length];
    const w = el("div", "welcome");
    w.id = "welcome";
    const mark = icon("logo", 44);
    mark.classList.add("welcome-mark");
    w.append(mark, el("h2", "", h), el("p", "", p));
    const grid = el("div", "suggest");
    for (const [ico, label, sub, act] of SUGGESTIONS) {
        const b = el("button");
        b.type = "button";
        b.append(icon(ico, 15), el("span", "", label));
        b.title = sub;
        b.onclick = event => runAction(act, event.currentTarget);
        grid.append(b);
    }
    w.append(grid);
    thread.prepend(w);
}

function runAction(act, opener) {
    if (act.open) { openOverlay(act.open, opener); return; }
    if (act.send) {
        if (chatBusy()) return toastMsg("Wait for the current request to finish.");
        say(act.send);
        return;
    }
    if (act.fill !== undefined) fill(act.fill, act.at);
    if (act.attach && !$("attachBtn").disabled) $("file").click();
}

function fill(text, at) {
    ta.value = text;
    resetOrigins(true);
    ta.focus();
    const c = at === undefined ? text.length : at;
    ta.setSelectionRange(c, c);
    autosize();
}

/* ---------- messages ---------- */

function apply(ev, replay) {
    if (ev.t === "user") {
        eventCount++;
        document.getElementById("welcome")?.remove();
        lastUser = ev.text;
        const w = el("div", "msg user-wrap");
        const u = el("div", "user", ev.text);
        if (ev.files && ev.files.length) u.append(el("div", "user-files", "Attached: " + ev.files.join(", ")));
        w.append(u);
        thread.append(w);
        if (!replay && pendingText !== null && (ev.n !== undefined ? ev.n === pendingN : pendingText === ev.text)) {
            pendingText = null;
            ta.value = "";
            resetOrigins(true);
            attached = [];
            renderFiles();
            autosize();
            renderState();
        }
    } else if (ev.t === "host") {
        host(ev.m, replay);
    }
    if (!replay) {
        $("chips").hidden = !eventCount;
        renderWorking();
        if (ev.t === "user" || nearBottom()) scrollToBottom(true);
        else showToBottom();
    }
}

function host(m, replay) {
    if (m.type === "assistant") {
        eventCount++;
        document.getElementById("welcome")?.remove();
        thread.append(assistantMsg(m.text, !!m.error));
    } else if (m.type === "notice") {
        eventCount++;
        document.getElementById("welcome")?.remove();
        thread.append(el("div", "msg note", m.text));
    } else if (m.type === "submitted") {
        shows.set(m.id, m.show || "");
    } else if (m.type === "networks") {
        eventCount++;
        document.getElementById("welcome")?.remove();
        thread.append(networksCard(state.ready).wrap);
    } else if (m.type === "prompt") {
        eventCount++;
        addPromptCard(m);
    } else if (m.type === "done") {
        eventCount++;
        addDone(m);
    }
}

function assistantMsg(text, isError) {
    const w = el("div", "msg assistant-wrap");
    const av = icon("logo", 24);
    av.classList.add("avatar");
    const body = el("div", "assistant-body");
    body.append(el("div", "assistant" + (isError ? " is-error" : ""), text));
    const acts = el("div", "msg-actions");
    acts.append(iconBtn("copy", "Copy", function () { copyText(text, this); }, 15));
    if (isError && lastUser) acts.append(iconBtn("retry", "Try again", () => {
        if (chatBusy()) return toastMsg("Wait for the current request to finish.");
        say(lastUser, [], [{kind:"paste", text:lastUser}]);
    }, 15));
    body.append(acts);
    w.append(av, body);
    return w;
}

function reviewButton() {
    const b = el("button", "btn primary", "Review and answer");
    b.type = "button";
    b.onclick = () => link && link.postMessage({ t: "review" });
    return b;
}

function addPromptCard(m) {
    const p = m.prompt;
    let c;
    if (p.kind === "approve") {
        const card = p.card;
        c = engineCard("Payment to approve", chip("Waiting for you", "pending"));
        c.body.append(el("div", "big", `${card.total_eth} ETH`));
        for (const pay of card.payments || []) {
            const who = el("span");
            who.append(document.createTextNode((pay.payee_name || "a new address") + " "), chip(pay.saved ? "saved" : "NOT SAVED", pay.saved ? "ok" : "bad"));
            c.body.append(row("To", who), row("Address", addrChip(pay.payee_address)), row("Amount", `${pay.amount_eth} ETH`));
            if (pay.over_cap) c.body.append(el("div", "banner bad", "Over a cap: needs the policy password."));
        }
        c.body.append(row("From", card.payer_name), row("Gas up to", `${card.max_fee_eth} ETH`, true));
        c.body.append(el("div", "note", "Nothing is sent until you approve and sign."));
    } else {
        const titles = {
            confirm: "Please confirm",
            password: "Policy password needed",
            keystore_password: "Add wallet: password needed",
            keystore_file: "Add wallet: choose the file",
            new_password: "Choose a policy password",
            stuck: "A payment is stuck",
        };
        c = engineCard(titles[p.kind] || "Needs your answer", chip("Waiting for you", "pending"));
        for (const l of p.lines || []) c.body.append(el("div", "line", typeof l === "string" ? l : l.text));
        if (p.kind === "password" && p.reason) c.body.append(el("div", "line", p.reason));
    }
    const actions = el("div", "actions");
    actions.append(reviewButton());
    c.body.append(actions);
    promptCards.set(m.re, c.head.lastChild);
    thread.append(c.wrap);
}

function settlePromptCard(re, code) {
    const chipEl = promptCards.get(re);
    if (!chipEl) return;
    chipEl.className = "chip-s " + (code === "ok" ? "ok" : "bad");
    chipEl.textContent = code === "ok" ? "Done" : code === "declined" ? "Declined" : "Ended";
    const card = chipEl.closest(".card");
    const actions = card && card.querySelector(".actions");
    if (actions) actions.remove();
    promptCards.delete(re);
}

function addDone(m) {
    settlePromptCard(m.re, m.code);
    const show = shows.get(m.re) || "";
    shows.delete(m.re);
    let c;
    if (m.ok && show === "status") c = statusCard(m.data);
    else if (m.ok && show === "history") c = historyCard(m.data);
    else if (m.ok && show === "activity") c = activityCard(m.data);
    else if (m.ok && show === "insight") c = insightCard(m.data);
    else if (m.ok && show === "rate") c = rateCard(m.data);
    else if (m.ok && show.startsWith("q:")) c = queryCard(show.slice(2), m.data);
    else if (m.ok) c = resultCard(m);
    else c = errorCard(m);
    thread.append(c.wrap);
}

/* ---------- scrolling ---------- */

function nearBottom() {
    return scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 140;
}
function scrollToBottom(smooth) {
    scroller.scrollTo({ top: scroller.scrollHeight, behavior: smooth ? "smooth" : "auto" });
    $("toBottom").hidden = true;
}
function showToBottom() {
    $("toBottom").hidden = false;
}
scroller.addEventListener("scroll", () => { $("toBottom").hidden = nearBottom(); });
$("toBottom").onclick = () => scrollToBottom(true);

/* ---------- composer ---------- */

function autosize() {
    // Empty means one line: the placeholder must never decide the height (it wraps while the panel is still narrow).
    if (!ta.value) { ta.style.height = ""; ta.style.overflowY = "hidden"; return; }
    ta.style.height = "auto";
    ta.style.height = Math.min(ta.scrollHeight, 168) + "px";
    ta.style.overflowY = ta.scrollHeight > 168 ? "auto" : "hidden";
}
// One marker per UTF-16 code unit, matching textarea selection offsets.
let knownText = "", origins = [], beforeEdit;
function resetOrigins(typed) {
    knownText = ta.value;
    origins = Array(knownText.length).fill(typed ? "typed" : "paste");
    beforeEdit = null;
}
ta.addEventListener("beforeinput", () => {
    if (knownText !== ta.value) resetOrigins(false);
    beforeEdit = [ta.selectionStart, ta.selectionEnd];
});
ta.addEventListener("input", (event) => {
    const next = ta.value;
    let [start, end] = beforeEdit || [0, knownText.length];
    const suffix = knownText.slice(end);
    const count = next.length - start - suffix.length;
    if (beforeEdit && count >= 0 && next.startsWith(knownText.slice(0, start)) && next.endsWith(suffix)) {
        const kind = ["insertText","insertLineBreak"].includes(event.inputType) ? "typed" : "paste";
        origins.splice(start, end - start, ...Array(count).fill(kind));
        knownText = next;
    } else if (beforeEdit && start === end && next.length < knownText.length && event.inputType.startsWith("delete")) {
        const removed = knownText.length - next.length;
        if (event.inputType.endsWith("Backward")) start -= removed;
        if (start >= 0 && next === knownText.slice(0,start) + knownText.slice(start + removed)) {
            origins.splice(start, removed);
            knownText = next;
        } else resetOrigins(false);
    } else resetOrigins(false);
    beforeEdit = null;
    autosize();
});
function composerSegments(text) {
    if (knownText !== ta.value) resetOrigins(false);
    const offset = ta.value.length - ta.value.trimStart().length;
    const segments = [];
    for (let i = 0; i < text.length; i++) {
        const kind = origins[offset + i] || "paste";
        if (segments.at(-1)?.kind === kind) segments.at(-1).text += text[i];
        else segments.push({kind, text:text[i]});
    }
    return segments.length <= 64 ? segments : [{kind:"paste", text}];
}
let taWidth = 0;
new ResizeObserver(() => {
    if (ta.clientWidth === taWidth) return;
    taWidth = ta.clientWidth;
    autosize();
}).observe(ta);
/* up/down arrows walk through earlier prompts, like a shell */
let promptHist = [];
try {
    const saved = JSON.parse(localStorage.getItem("promptHistory") || "[]");
    promptHist = (Array.isArray(saved) ? saved : []).filter((x) => typeof x === "string").filter(keepInHistory).slice(-50);
    // An entry saved before this check that looks like a secret is dropped from storage too.
    if (Array.isArray(saved) && promptHist.length !== saved.length) localStorage.setItem("promptHistory", JSON.stringify(promptHist));
} catch { /* none */ }
let histPos = -1;
let histDraft = "";
function remember(text) {
    histPos = -1;
    if (!keepInHistory(text)) return;
    if (promptHist[promptHist.length - 1] !== text) promptHist.push(text);
    promptHist = promptHist.slice(-50);
    try { localStorage.setItem("promptHistory", JSON.stringify(promptHist)); } catch { /* private window */ }
}
function recall(i) {
    ta.value = i < 0 ? histDraft : promptHist[i];
    resetOrigins(false);
    histPos = i;
    autosize();
    ta.setSelectionRange(ta.value.length, ta.value.length);
}
ta.addEventListener("keydown", (e) => {
    if ((e.key === "ArrowUp" || e.key === "ArrowDown") && !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey && !e.isComposing) {
        const up = e.key === "ArrowUp";
        const atEdge = up ? !ta.value.slice(0, ta.selectionStart).includes("\n") : !ta.value.slice(ta.selectionEnd).includes("\n");
        if (atEdge && ta.selectionStart === ta.selectionEnd && (histPos >= 0 || up)) {
            if (up && promptHist.length && histPos !== 0) {
                if (histPos < 0) { histDraft = ta.value; histPos = promptHist.length; }
                e.preventDefault();
                recall(histPos - 1);
            } else if (!up && histPos >= 0) {
                e.preventDefault();
                recall(histPos + 1 >= promptHist.length ? -1 : histPos + 1);
            }
        }
        return;
    }
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
        e.preventDefault();
        submit();
    }
});
$("form").addEventListener("submit", (e) => { e.preventDefault(); submit(); });

function submit() {
    if ($("send").disabled) return;
    const text = ta.value.trim();
    if (!text && attached.length) return fileNote('Say what the document is for, for example "pay parth 0.01 for this invoice".');
    if (!text) return;
    if (!link || state.conn !== "up" || !state.ready) return toastMsg("Not connected to the wallet yet. Your message is kept.");
    pendingText = text;
    pendingN = sayN + 1;
    remember(text);
    renderState();
    say(text, attached, composerSegments(text));
    // The text stays in the box until the worker confirms it was sent; if not, it is still there.
    setTimeout(() => {
        if (pendingText === text) {
            pendingText = null;
            renderState();
            toastMsg("That didn't send. Your message is kept.");
        }
    }, 4000);
}

/* ---------- attached documents: kept in memory until you send, then held by the host for that one request ---------- */

const MAX_FILES = 8;
const MAX_TOTAL = 600 * 1024;
let attached = [];

function cleanName(n) {
    let s = String(n).replace(/[^A-Za-z0-9 ._-]/g, "_").replace(/^\.+/, "");
    if (!s) s = "document";
    if (s.length > 64) {
        const dot = s.lastIndexOf(".");
        const ext = dot > 0 ? s.slice(dot, dot + 12) : "";
        s = s.slice(0, 64 - ext.length) + ext;
    }
    return s;
}

async function toBase64(file) {
    const buf = new Uint8Array(await file.arrayBuffer());
    let bin = "";
    for (let i = 0; i < buf.length; i += 0x8000) bin += String.fromCharCode.apply(null, buf.subarray(i, i + 0x8000));
    return btoa(bin);
}

function fileNote(text) {
    toastMsg(text);
}

function renderFiles() {
    const box = $("files");
    box.replaceChildren();
    box.hidden = !attached.length;
    attached.forEach((f, i) => {
        const c = el("span", "file-chip");
        c.append(icon("doc", 14), el("span", "file-name", f.filename), el("span", "file-size", `${Math.max(1, Math.round(f.size / 1024))} KB`));
        // Keep on this device: only a local model reads it, never a remote one (pipeline D132).
        const p = el("button", f.private ? "file-private on" : "file-private");
        p.type = "button";
        p.setAttribute("aria-pressed", f.private ? "true" : "false");
        p.setAttribute("aria-label", `Keep ${f.filename} on this device`);
        p.title = f.private ? "Kept on this device: only a local model reads it" : "Keep on this device";
        p.append(icon("lock", 12));
        p.onclick = () => { f.private = !f.private; renderFiles(); };
        c.append(p);
        const x = el("button", "file-x");
        x.type = "button";
        x.setAttribute("aria-label", `Remove ${f.filename}`);
        x.append(icon("close", 12));
        x.onclick = () => { attached.splice(i, 1); renderFiles(); };
        c.append(x);
        box.append(c);
    });
}

async function addFiles(list) {
    for (const file of list) {
        const total = attached.reduce((n, f) => n + f.size, 0);
        if (attached.length >= MAX_FILES) { fileNote("You can attach up to 8 documents."); break; }
        if (!file.size) { fileNote(`${file.name} is empty, so I left it out.`); continue; }
        if (total + file.size > MAX_TOTAL) { fileNote(`${file.name} would take the documents over 600 KB, so I left it out.`); continue; }
        attached.push({ filename: cleanName(file.name), content: await toBase64(file), size: file.size, private: false });
    }
    renderFiles();
}

$("attachBtn").onclick = () => $("file").click();
$("file").addEventListener("change", async () => {
    await addFiles([...$("file").files]);
    $("file").value = "";
});

/* quick actions under the composer */
const CHIPS = [
    ["Pay someone", { fill: "Pay ", at: 4 }],
    ["History", { send: "Show my last 10 payments" }],
    ["Request money", { fill: "Ask  to pay me  ETH", at: 4 }],
    ["Add payee", { fill: "Add payee  with address ", at: 10 }],
    ["Commands", { open: "Help" }],
];
for (const [label, act] of CHIPS) {
    const b = el("button", "chip", label);
    b.type = "button";
    b.onclick = event => runAction(act, event.currentTarget);
    $("chips").append(b);
}

/* ---------- balances in the wallet bar ---------- */

let balanceFor = null;
async function loadBalance() {
    // The engine sends a fresh `ready` after every request, so balances refresh after a payment too.
    const key = state.ready;
    if (!key || balanceFor === key) return;
    balanceFor = key;
    const m = await read({ intent: "status", sections: ["wallets"] });
    if (!m || !m.ok || !m.data || !Array.isArray(m.data.wallets)) { balanceFor = null; return; }
    balances = m.data.wallets;
    renderState();
}

/* ---------- the chosen wallet: shown on the front, the others in a dropdown ---------- */

function walletNames() {
    return Array.isArray(state.ready?.payers) ? state.ready.payers : balances.map((b) => b.name);
}

function currentWallet() {
    const names = walletNames();
    const pick = extensionPrefs.wallet;
    return names.includes(pick) ? pick : names[0] || null;
}

function chooseWallet(name) {
    extensionPrefs.wallet = name;
    chrome.storage.local.set({ extension_prefs: extensionPrefs }).catch(console.error);
    closeWalletPop();
    renderState();
    toastMsg(`Payments will come from ${short(name)} unless you name another wallet.`);
}

function walletPicker() {
    const name = currentWallet();
    const b = el("button", "tag wallet-pick");
    b.type = "button";
    b.setAttribute("aria-haspopup", "menu");
    b.setAttribute("aria-expanded", String(!!walletPop));
    b.title = name ? `Paying from ${name}. Click to choose another wallet.` : "No wallet yet";
    const bal = balances.find((x) => x.name === name);
    b.append(icon("wallet", 13), el("span", "wp-name", name ? short(name) : "No wallet"));
    if (bal) b.append(el("span", "wp-bal", `${orDash(bal.balance_eth).slice(0, 8)} ETH`));
    b.append(icon("chevdown", 13));
    b.onclick = () => (walletPop ? closeWalletPop() : openWalletPop(b));
    return b;
}

let walletPop = null;
function closeWalletPop() {
    if (!walletPop) return;
    walletPop.remove();
    walletPop = null;
    document.removeEventListener("pointerdown", walletOutside, true);
    document.removeEventListener("keydown", walletKey, true);
    const t = document.querySelector(".wallet-pick");
    if (t) t.setAttribute("aria-expanded", "false");
}
function walletOutside(e) { if (walletPop && !walletPop.contains(e.target) && !e.target.closest(".wallet-pick")) closeWalletPop(); }
function walletKey(e) {
    if (!walletPop) return;
    const items = [...walletPop.querySelectorAll("button.wp-item")];
    const i = items.indexOf(document.activeElement);
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closeWalletPop(); document.querySelector(".wallet-pick")?.focus(); }
    else if (e.key === "ArrowDown" && items.length) { e.preventDefault(); items[(i + 1) % items.length].focus(); }
    else if (e.key === "ArrowUp" && items.length) { e.preventDefault(); items[(i - 1 + items.length) % items.length].focus(); }
}

function openWalletPop(trigger) {
    closeWalletPop();
    const pop = el("div", "wallet-pop");
    pop.setAttribute("role", "menu");
    const cur = currentWallet();
    const list = balances.length ? balances : walletNames().map((n) => ({ name: n }));
    if (!list.length) pop.append(el("div", "s-empty", "No wallets yet."));
    for (const w of list) {
        const row = el("div", "wp-row");
        const pick = el("button", "wp-item");
        pick.type = "button";
        pick.setAttribute("role", "menuitemradio");
        pick.setAttribute("aria-checked", String(w.name === cur));
        const check = el("span", "wp-check");
        if (w.name === cur) check.append(icon("check", 14));
        const txt = el("span", "wp-text");
        txt.append(el("span", "wp-title", short(w.name)), el("span", "wp-sub", w.address ? short(w.address) : ""));
        pick.append(check, txt, el("span", "wp-amount", w.balance_eth === undefined ? "" : `${orDash(w.balance_eth).slice(0, 8)} ETH`));
        pick.onclick = () => chooseWallet(w.name);
        row.append(pick);
        if (w.address) row.append(iconBtn("copy", "Copy address", function () { copyText(w.address, this); }, 14));
        pop.append(row);
    }
    const manage = el("button", "wp-manage");
    manage.type = "button";
    manage.append(icon("plus", 14), document.createTextNode("Add or manage wallets"));
    manage.onclick = () => { closeWalletPop(); openOverlay("Wallet", $("walletBtn")); };
    pop.append(manage);
    document.body.append(pop);
    const r = trigger.getBoundingClientRect();
    const w = Math.min(pop.offsetWidth, window.innerWidth - 16);
    pop.style.left = Math.max(8, Math.min(r.left, window.innerWidth - w - 8)) + "px";
    pop.style.top = r.bottom + 6 + "px";
    walletPop = pop;
    trigger.setAttribute("aria-expanded", "true");
    document.addEventListener("pointerdown", walletOutside, true);
    document.addEventListener("keydown", walletKey, true);
    (pop.querySelector(".wp-item[aria-checked=true]") || pop.querySelector("button"))?.focus();
}

/* ---------- header and global keys ---------- */

$("newBtn").onclick = newChat;
$("walletBtn").onclick = event => openOverlay("Wallet", event.currentTarget);
$("settingsBtn").onclick = event => openOverlay("Settings", event.currentTarget);
$("menuClose").onclick = closeOverlay;
$("themeBtn").onclick = cycleTheme;
$("review").onclick = () => link && link.postMessage({ t: "review" });
document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && overlayOpen() && !$("dialog").childElementCount && appEl.dataset.sidebar !== "open") closeOverlay();
});
themeMedia.addEventListener("change", renderTheme);

autosize();
connectWorker();
loadExtensionPrefs();
