/* Setup state is profile-local. The engine and native host own their settings. */
let extensionPrefs = {};
let routingPrefsLoaded = false;
const pendingSettings = new Map();
let settingsN = 0;
let setupBox = null;
let setupConnectionKey = "";
let setupDraft = {};
let setupSubmitting = false;

function settingsRequest(type, fields = {}, onProgress = null) {
    return new Promise((resolve) => {
        if (!link) return resolve({ ok: false, message: "Not connected to the wallet." });
        if (panelProtocol === 0) return resolve({ ok: false, message: "The extension is still running an older version. Reload it from chrome://extensions and reopen the panel." });
        if (panelProtocol === null) return resolve({ ok: false, message: "Connecting to the extension. Try again in a moment." });
        const id = `settings${++settingsN}`;
        const timeout = () => {
            if (pendingSettings.delete(id)) resolve({ ok: false, message: "The wallet did not answer. Check the connection and try again." });
        };
        const request = { resolve, onProgress, timeout, timer: setTimeout(timeout, type === "zk_start" ? 130000 : 20000) };
        pendingSettings.set(id, request);
        link.postMessage({ t: type, id, ...fields });
    });
}
function onModelSettings(m) {
    const request = pendingSettings.get(m.tag);
    if (request) { pendingSettings.delete(m.tag); clearTimeout(request.timer); request.resolve(m); }
}
function onSetupAction(m) { onModelSettings(m); }
function onSetupProgress(m) {
    const request = pendingSettings.get(m.tag);
    if (!request) return;
    clearTimeout(request.timer);
    request.timer = setTimeout(request.timeout, 600000);
    request.onProgress?.(m.message);
}

async function loadExtensionPrefs() {
    try {
        const r = await chrome.storage.local.get("extension_prefs");
        extensionPrefs = r.extension_prefs && typeof r.extension_prefs === "object" ? r.extension_prefs : {};
        routingPrefsLoaded = true;
        renderTheme();
        $("themeBtn").disabled = false;
        renderState();
        if (extensionPrefs.setup !== "done") showSetup();
    } catch { toastMsg("Could not load extension settings."); }
}

async function savePrefs() { await chrome.storage.local.set({ extension_prefs: extensionPrefs }); }
function option(select, value, label) {
    const o = el("option", "", label); o.value = value; select.append(o);
}
function setupSelect(label, values, current) {
    const wrap = el("label", "setup-field", label);
    const select = el("select", "setup-input");
    for (const [value, title] of values) option(select, value, title);
    if (values.some(([value]) => value === current)) select.value = current;
    wrap.append(select);
    return { wrap, select };
}
function setupButton(label, fn, primary = false) {
    const b = el("button", "btn" + (primary ? " primary" : ""), label);
    b.type = "button"; b.onclick = fn; return b;
}
async function networkChange(network, onProgress) {
    if (!state.ready) return { ok: false, message: "Connect to the wallet first." };
    if (state.ready.network === network) return { ok: true };
    return settingsRequest("setup_network", { network }, onProgress);
}

function setupStep() {
    return extensionPrefs.setup === "review" || extensionPrefs.setup === 2 ? "review" : "wallet";
}

function showSetup() {
    if (!setupBox) {
        setupBox = el("section", "setup-overlay");
        setupBox.setAttribute("role", "dialog");
        setupBox.setAttribute("aria-modal", "true");
        setupBox.setAttribute("aria-labelledby", "setup-title");
        document.body.append(setupBox);
    }
    setupBox.hidden = false;
    $("app").inert = true;
    renderSetup(true);
}

function openSetupPanel(panel, opener) {
    setupBox.hidden = true;
    $("app").inert = false;
    $("menuClose").setAttribute("aria-label", "Back to setup");
    $("menuClose").dataset.tip = "Back to setup";
    openOverlay(panel, opener);
}

function resumeSetup() {
    if (!setupBox?.hidden) return false;
    $("menuClose").setAttribute("aria-label", "Back to chat");
    $("menuClose").dataset.tip = "Back to chat";
    showSetup();
    return true;
}

async function saveSetupStep(step) {
    const previous = extensionPrefs.setup;
    extensionPrefs.setup = step;
    try {
        await savePrefs();
        return true;
    } catch {
        extensionPrefs.setup = previous;
        toastMsg("Could not save setup progress.");
        return false;
    }
}

async function finishSetup(startChat = false) {
    if (!await saveSetupStep("done")) return;
    setupBox?.remove();
    setupBox = null;
    setupDraft = {};
    $("app").inert = false;
    if (startChat && state.ready && currentWallet() && !$("ask").value) {
        fill("Show my balance");
    } else {
        $("ask").focus();
    }
}

async function goToSetupStep(step) {
    if (await saveSetupStep(step)) renderSetup(true);
}

function setupConnection() {
    return JSON.stringify([state.conn, state.ready?.network, walletNames(), panelProtocol]);
}

function renderSetup(focus = false) {
    if (!setupBox || setupBox.hidden) return;
    const review = setupStep() === "review";
    setupConnectionKey = setupConnection();
    const card = el("div", "setup-card");
    const title = el("h2", "", review ? "Models and privacy" : "Wallet and network");
    title.id = "setup-title";
    title.tabIndex = -1;
    card.append(el("div", "setup-kicker", review ? "Step 2 of 2" : "Step 1 of 2"), title);
    const body = el("div", "setup-content");
    const actions = el("div", "actions setup-actions");
    actions.append(setupButton("Skip setup", () => finishSetup()));
    const status = el("p", "note");
    status.setAttribute("role", "status");
    if (review) {
        renderSetupReview(body);
        actions.append(setupButton("Back", () => goToSetupStep("wallet")), setupButton("Start chatting", () => finishSetup(true), true));
    } else {
        renderSetupWallet(body, actions, status);
        body.append(status);
    }
    card.append(body, actions);
    setupBox.replaceChildren(card);
    if (focus) title.focus();
}

function renderSetupWallet(body, actions, status) {
    const names = walletNames();
    const wallet = setupSelect("Wallet", names.map(name => [name, name]), names.includes(setupDraft.wallet) ? setupDraft.wallet : currentWallet());
    const network = setupSelect("Network", NETS.map(name => [name, name]), setupDraft.network || state.ready?.network);
    wallet.select.onchange = () => { setupDraft.wallet = wallet.select.value; };
    network.select.onchange = () => { setupDraft.network = network.select.value; };
    if (state.ready) {
        if (names.length) body.append(wallet.wrap);
        else {
            const open = setupButton("Open Wallet", () => openSetupPanel("Wallet", open));
            body.append(el("p", "note", "No saved wallet."), open);
        }
        body.append(network.wrap);
    } else {
        status.textContent = state.conn === "down" ? "Connect the wallet companion to continue." : "Connecting to your wallet…";
    }
    const review = setupButton("Open confirmation", () => link?.postMessage({ t: "review" }));
    review.hidden = true;
    body.append(review);
    const next = setupButton("Continue", async () => {
        setupSubmitting = true;
        const buttons = Array.from(actions.children);
        for (const control of [...buttons, wallet.select, network.select]) control.disabled = true;
        const changing = state.ready?.network !== network.select.value;
        if (changing) status.textContent = "Requesting the network change…";
        try {
            const result = await networkChange(network.select.value, message => {
                status.textContent = message;
                review.hidden = false;
            });
            if (!result.ok) {
                status.textContent = result.message || "The network was not changed.";
                return;
            }
            const name = wallet.select.value;
            if (walletNames().includes(name) && name !== extensionPrefs.wallet) chooseWallet(name);
            await goToSetupStep("review");
        } finally {
            setupSubmitting = false;
            review.hidden = true;
            for (const control of [...buttons, wallet.select, network.select]) control.disabled = false;
            next.disabled = !state.ready;
        }
    }, true);
    next.disabled = !state.ready;
    actions.append(next);
}

function renderSetupReview(body) {
    const models = el("p", "note", "Loading model settings…");
    const configure = setupButton("Configure models", () => openSetupPanel("Settings", configure));
    const privacy = el("p", "note");
    privacy.dataset.setupPrivacy = "";
    const change = setupButton("Change privacy", () => openSetupPanel("Privacy", change));
    body.append(el("div", "sub", "Models"), models, configure, el("div", "sub", "Privacy"), privacy, change);
    renderSetupPrivacy(privacy);
    settingsRequest("model_get").then(reply => {
        if (!models.isConnected) return;
        const { planner, extractor } = reply.settings || {};
        if (!reply.ok || !planner) {
            models.textContent = reply.message || "Model settings unavailable.";
            return;
        }
        const label = role => [role.provider, role.model].filter(Boolean).join(" · ");
        models.replaceChildren(el("span", "", `Planner: ${label(planner)}`), el("br"),
            el("span", "", `Extractor: ${extractor ? label(extractor) : "Same as Planner"}`));
    });
    if (state.ready && panelProtocol >= 3) link?.postMessage({ t: "privacy_get" });
}

function renderSetupPrivacy(node) {
    const privacy = state.privacy;
    const labels = { regular: "Regular", enhanced: "Enhanced", maximum: "Maximum" };
    node.textContent = privacy?.blocked ? "Finish applying a mode in Privacy."
        : labels[privacy?.mode] || "Your current routing is still active.";
}

function refreshSetup() {
    if (!setupBox || setupBox.hidden || setupSubmitting) return;
    if (setupConnectionKey !== setupConnection()) renderSetup(setupBox.contains(document.activeElement));
    else {
        const status = setupBox.querySelector("[data-setup-privacy]");
        if (status) renderSetupPrivacy(status);
    }
}

async function restartSetup() {
    if (!await saveSetupStep("wallet")) return;
    setupDraft = {};
    closeOverlay();
    showSetup();
}


async function renderPaymentDefaults(container) {
    container.replaceChildren(el("div", "note", "Loading payment defaults…"));
    const reply = await read({ intent: "status", sections: ["settings"] });
    if (!container.isConnected) return;
    container.replaceChildren();
    const saved = reply?.ok && reply.data?.settings;
    if (!saved) {
        container.append(el("div", "note", reply?.message || reply?.text || "Connect to the wallet to load payment defaults."),
            setupButton("Retry payment defaults", () => renderPaymentDefaults(container)));
        return;
    }
    const prefs = [
        ["Batching mode", [["ask", "Ask every time"], ...["A", "B", "B.1", "B.2"].map(v => [v, v])], saved.batch_mode, "batch_mode", mode => ({ mode })],
        ["Recurring method", [["ask", "Ask every time"], ["7702", "EIP-7702"], ["batch_payer", "Batch payer"]], saved.recurring_method, "recurring_method", method => ({ method })],
    ];
    for (const [label, options, current, action, args] of prefs) {
        const supported = options.some(([value]) => value === current);
        const { wrap, select } = setupSelect(label, supported ? options : [["", "Unavailable"]], current);
        const save = setupButton("Review " + label.toLowerCase(), () => doAction(action, args(select.value)));
        select.disabled = !supported;
        save.disabled = true;
        select.onchange = () => { save.disabled = select.value === current; };
        container.append(wrap, save);
    }
}

async function renderModels(container) {
    container.replaceChildren(el("div", "note", "Loading model settings…"));
    const result = await settingsRequest("model_get");
    if (!container.isConnected) return;
    container.replaceChildren();
    if (!result.ok) {
        container.append(el("div", "note", result.message || "Model settings unavailable."), setupButton("Retry models", () => renderModels(container)));
        return;
    }
    for (const role of ["planner", "extractor"]) {
        const saved = result.settings[role];
        const fieldset = el("fieldset", "setup-model");
        fieldset.append(el("legend", "", role === "planner" ? "Planner" : "Extractor"));
        const choices = role === "extractor" ? [["same", "Same as planner"]] : [];
        choices.push(...["ollama", "groq", "openai", "openrouter", "custom"].map(p => [p, p]));
        const provider = setupSelect("Provider", choices, saved?.provider || "same");
        const model = setupText("Model", saved?.model || "");
        const url = setupText("Custom provider URL", saved?.url || "");
        const key = setupText("API key (leave blank to keep existing)", "", "password");
        const status = el("div", "note"); status.setAttribute("role", "status");
        const refresh = () => {
            model.wrap.hidden = provider.select.value === "same";
            url.wrap.hidden = provider.select.value !== "custom";
            key.wrap.hidden = ["same", "ollama"].includes(provider.select.value);
        };
        provider.select.onchange = refresh; refresh();
        const save = setupButton("Save " + role, async () => {
            save.disabled = true;
            const request = { role, provider: provider.select.value, model: model.input.value, url: url.input.value, key: key.input.value };
            const promise = settingsRequest("model_set", request);
            key.input.value = ""; request.key = "";
            const r = await promise;
            status.textContent = r.ok ? "Model settings saved." : (r.message || "Could not save settings.");
            save.disabled = false;
        });
        fieldset.append(provider.wrap, model.wrap, url.wrap, key.wrap, save, status);
        container.append(fieldset);
    }
}
function setupText(label, value, type = "text") {
    const wrap = el("label", "setup-field", label);
    const input = el("input", "setup-input"); input.type = type; input.value = value;
    input.autocomplete = "off"; input.maxLength = type === "password" ? 512 : 512;
    wrap.append(input); return { wrap, input };
}
