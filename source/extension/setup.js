/* Setup state is profile-local. The engine and native host own their settings. */
let extensionPrefs = {};
let routingPrefsLoaded = false;
const pendingSettings = new Map();
let settingsN = 0;
let setupBox = null;
let setupConnectionKey = "";
let setupDraft = {};
let setupSubmitting = false;
let refreshSetupControls = () => {};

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

const LEVEL_LABELS = ["Regular", "Enhanced", "Maximum"];
const FILTER_LEVELS = ["easy", "medium", "hard"];

function levelSlider(label, describedBy, initial, defaultIndex = -1) {
    const slider = el("input", "level-slider");
    slider.type = "range";
    slider.min = 0;
    slider.max = 2;
    slider.step = 1;
    slider.value = initial;
    slider.setAttribute("aria-label", label);
    slider.setAttribute("aria-describedby", describedBy);
    const labels = el("div", "level-labels");
    labels.setAttribute("aria-hidden", "true");
    labels.append(...LEVEL_LABELS.map((name, i) => el("span", "", i === defaultIndex ? name + " (default)" : name)));
    return { slider, labels };
}

function filteringLevel() {
    return FILTER_LEVELS.includes(extensionPrefs.safety) ? extensionPrefs.safety : "medium";
}

function filteringControls(id, onSaving = () => {}) {
    const box = el("fieldset", "setup-model");
    const description = el("p", "note");
    description.id = id + "-description";
    const { slider, labels } = levelSlider("Filtering level", description.id, FILTER_LEVELS.indexOf(filteringLevel()), 1);
    const status = el("p", "note");
    status.setAttribute("role", "status");
    const descriptions = [
        "Flags suspicious instructions and usually continues with usable content. The AI can read hidden text that passes the scan.",
        "Withholds hidden text and can ask before continuing with usable content.",
        "Blocks content after one line is flagged as suspicious or tagged as hidden text. An uncertain result can require confirmation.",
    ];
    const preview = () => {
        const index = Number(slider.value);
        slider.setAttribute("aria-valuetext", LEVEL_LABELS[index] + (index === 1 ? " (default)" : ""));
        description.textContent = descriptions[index];
    };
    slider.oninput = preview;
    slider.onchange = async () => {
        const previous = extensionPrefs.safety;
        const level = FILTER_LEVELS[Number(slider.value)];
        if (level === filteringLevel()) return;
        slider.disabled = true;
        onSaving(true);
        status.textContent = "";
        extensionPrefs.safety = level;
        try {
            await savePrefs();
            status.textContent = "Filtering saved.";
        } catch {
            if (previous === undefined) delete extensionPrefs.safety;
            else extensionPrefs.safety = previous;
            slider.value = FILTER_LEVELS.indexOf(filteringLevel());
            preview();
            status.textContent = "Could not save Filtering. Try again.";
        } finally {
            slider.disabled = false;
            onSaving(false);
        }
    };
    preview();
    box.append(el("legend", "", "Filtering"),
        el("p", "note", "Checks attachments, web pages, and pasted text for suspicious instructions."),
        slider, labels, description, status,
        el("p", "note", "Changing Filtering starts a new pipeline session on your next message. Reattach any documents you want to use."));
    return box;
}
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
    if (extensionPrefs.setup === "privacy") return "privacy";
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
    const step = setupStep();
    const titles = { wallet: "Wallet and network", review: "Models and filtering", privacy: "Privacy" };
    const numbers = { wallet: 1, review: 2, privacy: 3 };
    refreshSetupControls = () => {};
    setupConnectionKey = setupConnection();
    const card = el("div", "setup-card");
    const title = el("h2", "", titles[step]);
    title.id = "setup-title";
    title.tabIndex = -1;
    card.append(el("div", "setup-kicker", `Step ${numbers[step]} of 3`), title);
    const body = el("div", "setup-content");
    const actions = el("div", "actions setup-actions");
    const skip = setupButton("Skip setup", () => finishSetup());
    actions.append(skip);
    const status = el("p", "note");
    status.setAttribute("role", "status");
    if (step === "review") {
        renderSetupReview(body, actions, skip, status);
    } else if (step === "privacy") {
        const back = setupButton("Back", () => goToSetupStep("review"));
        const finish = setupButton("Start chatting", () => finishSetup(true), true);
        actions.append(back, finish);
        const refresh = renderPrivacyControls(body, { onboarding: true, onState: previewing => {
            const privacy = state.privacy;
            skip.disabled = back.disabled = !!privacy?.changing;
            finish.disabled = !!privacy?.blocked || !!privacy?.changing;
            finish.textContent = previewing ? "Keep current routing" : "Start chatting";
        } });
        refreshSetupControls = refresh;
    } else {
        renderSetupWallet(body, actions, status);
        body.append(status);
    }
    card.append(body, actions);
    setupBox.replaceChildren(card);
    refreshSetupControls();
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

function renderSetupReview(body, actions, skip, status) {
    const models = el("div", "setup-models");
    const back = setupButton("Back", () => goToSetupStep("wallet"));
    const next = setupButton("Continue", () => goToSetupStep("privacy"), true);
    let filterSaving = false;
    let modelSaving = false;
    let modelDirty = false;
    const update = () => {
        skip.disabled = back.disabled = next.disabled = filterSaving || modelSaving || modelDirty;
        status.textContent = modelDirty ? "Save or discard your model edits before leaving this step." : "";
    };
    body.append(models, filteringControls("setup-filtering", saving => {
        filterSaving = saving;
        update();
    }), status);
    actions.append(back, next);
    renderModels(models, (dirty, saving) => {
        modelDirty = dirty;
        modelSaving = saving;
        update();
    });
}

function refreshSetup() {
    if (!setupBox || setupBox.hidden || setupSubmitting) return;
    if (setupStep() === "wallet" && setupConnectionKey !== setupConnection()) {
        renderSetup(setupBox.contains(document.activeElement));
    } else refreshSetupControls();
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

async function renderModels(container, onEdits) {
    container.replaceChildren(el("div", "note", "Loading model settings…"));
    const result = await settingsRequest("model_get");
    if (!container.isConnected) return;
    container.replaceChildren();
    if (!result.ok) {
        container.append(el("div", "note", result.message || "Model settings unavailable."), setupButton("Retry models", () => renderModels(container, onEdits)));
        return;
    }
    const changes = new Map();
    const publish = () => onEdits?.(
        [...changes.values()].some(change => change.dirty),
        [...changes.values()].some(change => change.saving),
    );
    for (const role of ["planner", "extractor"]) {
        const saved = result.settings[role];
        const fieldset = el("fieldset", "setup-model");
        const title = role === "planner" ? "Planner" : "Extractor";
        fieldset.append(el("legend", "", title));
        if (onEdits) fieldset.append(el("p", "note", role === "planner"
            ? "Turns your request into a plan."
            : "Reads source material when the plan needs it."));
        const choices = role === "extractor" ? [["same", "Same as planner"]] : [];
        choices.push(...["ollama", "groq", "openai", "openrouter", "custom"].map(p => [p, p]));
        const provider = setupSelect("Provider", choices, saved?.provider || "same");
        const model = setupText("Model", saved?.model || "");
        const url = setupText("Custom provider URL", saved?.url || "");
        const key = setupText("API key (leave blank to keep existing)", "", "password");
        const status = el("div", "note"); status.setAttribute("role", "status");
        const controls = [provider.select, model.input, url.input, key.input];
        const values = () => controls.slice(0, 3).map(input => input.value);
        const change = { dirty: false, saving: false };
        changes.set(role, change);
        let savedValues = values();
        let failedSave = false;
        const discard = setupButton(`Discard ${title} edits`, () => {
            controls.forEach((input, index) => { input.value = savedValues[index] ?? ""; });
            failedSave = false;
            status.textContent = "";
            refresh();
        });
        const refresh = () => {
            model.wrap.hidden = provider.select.value === "same";
            url.wrap.hidden = provider.select.value !== "custom";
            key.wrap.hidden = ["same", "ollama"].includes(provider.select.value);
            change.dirty = failedSave || (!key.wrap.hidden && !!key.input.value)
                || values().some((value, i) => value !== savedValues[i]);
            discard.hidden = !change.dirty;
            publish();
        };
        provider.select.onchange = refresh;
        for (const input of controls.slice(1)) input.oninput = refresh;
        refresh();
        const save = setupButton("Save " + title, async () => {
            change.saving = true;
            for (const input of [...controls, save, discard]) input.disabled = true;
            publish();
            const request = { role, provider: provider.select.value, model: model.input.value, url: url.input.value, key: key.input.value };
            const promise = settingsRequest("model_set", request);
            key.input.value = ""; request.key = "";
            const r = await promise;
            if (r.ok) savedValues = values();
            failedSave = !r.ok;
            status.textContent = r.ok ? "Model settings saved." : (r.message || "Could not save settings.");
            change.saving = false;
            for (const input of [...controls, save, discard]) input.disabled = false;
            refresh();
        });
        fieldset.append(provider.wrap, model.wrap, url.wrap, key.wrap, save);
        if (onEdits) fieldset.append(discard);
        fieldset.append(status);
        container.append(fieldset);
    }
}
function setupText(label, value, type = "text") {
    const wrap = el("label", "setup-field", label);
    const input = el("input", "setup-input"); input.type = type; input.value = value;
    input.autocomplete = "off"; input.maxLength = type === "password" ? 512 : 512;
    wrap.append(input); return { wrap, input };
}
