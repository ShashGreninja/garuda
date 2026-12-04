/* The conversation history sidebar, the confirm dialog and toasts. The worker owns the data; this only draws it. */

const $ = (id) => document.getElementById(id);
const appEl = $("app");
const sidebar = $("sidebar");
const scrim = $("scrim");

let sess = null; // { active, list } until the worker's first snapshot arrives
let sideQuery = "";
const DAY = 86400000;
const GROUPS = ["Today", "Yesterday", "Previous 7 days", "Previous 30 days", "Older"];

/* ---------- small UI helpers ---------- */

let toastTimer = null;
function toastMsg(text) {
    const t = $("toast");
    t.textContent = text;
    t.hidden = false;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => { t.hidden = true; }, 2600);
}

/** A modal confirmation. Resolves true only when the user picks the confirm button. */
function confirmDialog({ title, body, confirm, danger }) {
    return new Promise((resolve) => {
        const d = $("dialog");
        const prevFocus = document.activeElement;
        const box = el("div", "dialog-box");
        box.append(el("h3", "", title), el("p", "", body));
        const done = (v) => {
            d.hidden = true;
            d.replaceChildren();
            document.removeEventListener("keydown", onKey, true);
            if (prevFocus && prevFocus.focus) prevFocus.focus();
            resolve(v);
        };
        const cancel = el("button", "btn", "Cancel");
        cancel.type = "button";
        cancel.onclick = () => done(false);
        const ok = el("button", "btn " + (danger ? "danger solid" : "primary"), confirm);
        ok.type = "button";
        ok.onclick = () => done(true);
        const actions = el("div", "dialog-actions");
        actions.append(cancel, ok);
        box.append(actions);
        const onKey = (e) => {
            if (e.key === "Escape") { e.preventDefault(); done(false); }
            if (e.key === "Tab") {
                const f = [cancel, ok];
                const i = f.indexOf(document.activeElement);
                e.preventDefault();
                f[(i + (e.shiftKey ? -1 : 1) + f.length) % f.length].focus();
            }
        };
        document.addEventListener("keydown", onKey, true);
        d.addEventListener("pointerdown", (e) => { if (e.target === d) done(false); }, { once: true });
        d.replaceChildren(box);
        d.hidden = false;
        (danger ? cancel : ok).focus();
    });
}

/* ---------- open and close ---------- */

function sideOpen(open) {
    const isOpen = appEl.dataset.sidebar === "open";
    if (open === isOpen) return;
    sidebar.inert = !open;
    $("sideBtn").setAttribute("aria-expanded", String(open));
    if (open) {
        scrim.hidden = false;
        requestAnimationFrame(() => { appEl.dataset.sidebar = "open"; });
        renderSidebar();
        setTimeout(() => $("search").focus(), 180);
    } else {
        appEl.dataset.sidebar = "closed";
        setTimeout(() => { if (appEl.dataset.sidebar === "closed") scrim.hidden = true; }, 260);
        $("sideBtn").focus();
    }
}

/* ---------- grouping ---------- */

function dayStart(t) {
    const d = new Date(t);
    d.setHours(0, 0, 0, 0);
    return d.getTime();
}

function groupOf(ts) {
    const diff = Math.round((dayStart(Date.now()) - dayStart(ts)) / DAY);
    if (diff <= 0) return "Today";
    if (diff === 1) return "Yesterday";
    if (diff <= 7) return "Previous 7 days";
    if (diff <= 30) return "Previous 30 days";
    return "Older";
}

/* ---------- list ---------- */

function renderSidebar() {
    const box = $("sideScroll");
    box.replaceChildren();
    if (!sess) {
        for (const w of ["w80", "w60", "w80", "w40"]) box.append(el("span", "skeleton " + w));
        return;
    }
    const q = sideQuery.trim().toLowerCase();
    const list = sess.list.filter((s) => !q || s.title.toLowerCase().includes(q) || (s.preview || "").toLowerCase().includes(q));
    if (!list.length) {
        const e = el("div", "s-empty");
        e.append(icon(q ? "search" : "history", 28), el("div", "", q ? "No conversations match." : "No conversations yet."));
        box.append(e);
        return;
    }
    const pinned = list.filter((s) => s.pinned).sort((a, b) => b.pinnedAt - a.pinnedAt);
    if (pinned.length) {
        const g = el("div", "group-label");
        g.append(icon("pin", 12), document.createTextNode("Pinned"));
        box.append(g, ...pinned.map(sessionRow));
    }
    const rest = list.filter((s) => !s.pinned);
    for (const name of GROUPS) {
        const items = rest.filter((s) => groupOf(s.updatedAt) === name).sort((a, b) => b.updatedAt - a.updatedAt);
        if (!items.length) continue;
        box.append(el("div", "group-label", name), ...items.map(sessionRow));
    }
}

function sessionRow(s) {
    const row = el("div", "s-item");
    row.dataset.id = s.id;
    if (s.id === sess.active) row.setAttribute("aria-current", "true");
    const main = el("button", "s-main");
    main.type = "button";
    if (s.pinned) { const p = icon("pin", 13); p.classList.add("pinned"); main.append(p); }
    main.append(el("span", "s-title", s.title));
    main.title = s.title;
    main.onclick = () => openChat(s.id);
    const more = iconBtn("dots", "More options", () => showMenu(more, s), 16);
    more.classList.add("s-more");
    more.setAttribute("aria-haspopup", "menu");
    more.setAttribute("aria-expanded", "false");
    row.append(main, more);
    return row;
}

function openChat(id) {
    if (id === sess.active) return sideOpen(false);
    if (chatBusy()) return toastMsg("Finish the open request first.");
    link && link.postMessage({ t: "s_open", id });
    sideOpen(false);
}

/* ---------- context menu: pin, rename, delete ---------- */

let menuEl = null;
function closeMenu() {
    if (!menuEl) return;
    const trigger = menuEl._trigger;
    menuEl.remove();
    menuEl = null;
    if (trigger) trigger.setAttribute("aria-expanded", "false");
    document.removeEventListener("pointerdown", outside, true);
    document.removeEventListener("keydown", menuKey, true);
}
function outside(e) { if (menuEl && !menuEl.contains(e.target)) closeMenu(); }
function menuKey(e) {
    if (!menuEl) return;
    const items = [...menuEl.querySelectorAll("button")];
    const i = items.indexOf(document.activeElement);
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); const t = menuEl._trigger; closeMenu(); t && t.focus(); }
    else if (e.key === "ArrowDown") { e.preventDefault(); items[(i + 1) % items.length].focus(); }
    else if (e.key === "ArrowUp") { e.preventDefault(); items[(i - 1 + items.length) % items.length].focus(); }
}

function showMenu(trigger, s) {
    closeMenu();
    const m = el("div", "ctx-menu");
    m.setAttribute("role", "menu");
    const add = (ico, label, fn, danger) => {
        const b = el("button", danger ? "danger" : "");
        b.type = "button";
        b.setAttribute("role", "menuitem");
        b.append(icon(ico, 15), document.createTextNode(label));
        b.onclick = () => { closeMenu(); fn(); };
        m.append(b);
    };
    add("pin", s.pinned ? "Unpin" : "Pin", () => link && link.postMessage({ t: "s_pin", id: s.id, pinned: !s.pinned }));
    add("edit", "Rename", () => startRename(s));
    add("trash", "Delete", () => deleteChat(s), true);
    document.body.append(m);
    const r = trigger.getBoundingClientRect();
    const w = m.offsetWidth;
    m.style.left = Math.max(8, Math.min(r.right - w, window.innerWidth - w - 8)) + "px";
    m.style.top = Math.min(r.bottom + 4, window.innerHeight - m.offsetHeight - 8) + "px";
    m._trigger = trigger;
    trigger.setAttribute("aria-expanded", "true");
    menuEl = m;
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("keydown", menuKey, true);
    m.querySelector("button").focus();
}

function startRename(s) {
    const host = [...$("sideScroll").querySelectorAll(".s-item")].find((r) => r.dataset.id === s.id);
    if (!host) return;
    const input = document.createElement("input");
    input.className = "s-rename";
    input.value = s.title;
    input.maxLength = 80;
    input.setAttribute("aria-label", "Conversation name");
    host.replaceChildren(input);
    input.focus();
    input.select();
    let finished = false;
    const finish = (save) => {
        if (finished) return;
        finished = true;
        const t = input.value.trim();
        if (save && t && t !== s.title) link && link.postMessage({ t: "s_rename", id: s.id, title: t });
        renderSidebar();
    };
    input.addEventListener("keydown", (e) => {
        if (e.key === "Enter") finish(true);
        else if (e.key === "Escape") { e.stopPropagation(); finish(false); }
    });
    input.addEventListener("blur", () => finish(true));
}

async function deleteChat(s) {
    const ok = await confirmDialog({
        title: "Delete this conversation?",
        body: `"${s.title}" and its messages will be removed from this browser. This can't be undone. Payments you already made are not affected.`,
        confirm: "Delete",
        danger: true,
    });
    if (ok) link && link.postMessage({ t: "s_delete", id: s.id });
}

/* ---------- wiring ---------- */

$("sideBtn").onclick = () => sideOpen(appEl.dataset.sidebar !== "open");
$("sideClose").onclick = () => sideOpen(false);
scrim.onclick = () => sideOpen(false);
$("newChat").onclick = () => { newChat(); sideOpen(false); };
$("search").addEventListener("input", (e) => { sideQuery = e.target.value; renderSidebar(); });
document.addEventListener("keydown", (e) => { if (e.key === "Escape" && appEl.dataset.sidebar === "open" && !menuEl && !$("dialog").childElementCount) sideOpen(false); });
sidebar.inert = true;
$("newChatIcon").append(icon("plus", 15));
renderSidebar();
