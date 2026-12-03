/* Setup state is profile-local. The engine and native host own their settings. */
let extensionPrefs = {};
let routingPrefsLoaded = false;
const pendingSettings = new Map();
let settingsN = 0;
let setupBox = null;
let setupWallets = "";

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

function showSetup() {
    if (!setupBox) {
        setupBox = el("section", "setup-overlay");
        setupBox.setAttribute("role", "dialog");
        setupBox.setAttribute("aria-modal", "true");
        setupBox.setAttribute("aria-label", "Wallet setup");
        document.body.append(setupBox);
    }
    renderSetup();
}
async function finishSetup() {
    extensionPrefs.setup = "done";
    try { await savePrefs(); } catch { toastMsg("Could not save setup progress."); return; }
    setupBox?.remove(); setupBox = null;
}
async function nextSetup() {
    extensionPrefs.setup = Math.min((Number(extensionPrefs.setup) || 0) + 1, 2);
    try { await savePrefs(); } catch { toastMsg("Could not save setup progress."); return; }
    renderSetup();
}
function renderSetup() {
    if (!setupBox) return;
    const step = Math.min(Number(extensionPrefs.setup) || 0, 2);
    setupBox.replaceChildren();
    const card = el("div", "setup-card");
    card.append(el("div", "setup-kicker", `SETUP  ${step + 1} / 3`));
    const body = el("div", "setup-content");
    const status = el("div", "note"); status.setAttribute("role", "status");
    const actions = el("div", "actions setup-actions");
    const skip = setupButton("Skip setup", finishSetup);
    if (step === 0) {
        setupWallets = JSON.stringify([!!state.ready, walletNames()]);
        card.append(el("h2", "", "Choose a wallet"), el("p", "note", "Choose an existing wallet for this browser profile."));
        const names = walletNames();
        const choices = setupSelect("Default wallet", names.map(n => [n, n]), currentWallet());
        if (names.length) body.append(choices.wrap);
        else body.append(el("p", "note", state.ready ? "No wallets found. Add one from Wallet after setup." : "Connect to the wallet to choose a wallet."));
        actions.append(skip, setupButton("Continue", async () => {
            if (names.length && walletNames().includes(choices.select.value)) chooseWallet(choices.select.value);
            await nextSetup();
        }, true));
    } else if (step === 1) {
        card.append(el("h2", "", "Choose a network"), el("p", "note", "Your wallet uses pinned test networks."));
        const choices = setupSelect("Network", NETS.map(n => [n, n]), state.ready?.network);
        body.append(choices.wrap);
        const review = setupButton("Open confirmation", () => link?.postMessage({ t: "review" }));
        review.hidden = true;
        const skipStep = setupButton("Skip this step", nextSetup);
        const next = setupButton("Continue", async () => {
            next.disabled = true; choices.select.disabled = true; skip.disabled = true; skipStep.disabled = true;
            status.textContent = "Requesting the network change…";
            const result = await networkChange(choices.select.value, message => { status.textContent = message; review.hidden = false; });
            next.disabled = false; choices.select.disabled = false; skip.disabled = false; skipStep.disabled = false; review.hidden = true;
            if (!result.ok) { status.textContent = result.message || "The network was not changed."; return; }
            await nextSetup();
        }, true);
        body.append(review);
        actions.append(skip, next, skipStep);
    } else {
        card.append(el("h2", "", "Your model"), el("p", "note", "Keep your current model, or change it later in Settings."));
        const info = el("p", "note", "Loading model settings…"); body.append(info);
        const retry = setupButton("Retry", () => loadModel()); retry.hidden = true; body.append(retry);
        const loadModel = () => { info.textContent = "Loading model settings…"; retry.hidden = true; settingsRequest("model_get").then(r => {
            if (!info.isConnected) return;
            info.textContent = r.ok ? `Planner: ${r.settings.planner.provider} · ${r.settings.planner.model}` : (r.message || "Model settings are unavailable.");
            retry.hidden = !!r.ok;
        }); };
        loadModel();
        actions.append(setupButton("Finish", finishSetup, true));
    }
    body.append(status); card.append(body, actions); setupBox.append(card);
}

function refreshSetupWallets() {
    if (setupBox && (Number(extensionPrefs.setup) || 0) === 0 &&
        setupWallets !== JSON.stringify([!!state.ready, walletNames()])) renderSetup();
}

function walletSettingsControls() {
    const box = el("div");
    const names = walletNames();
    const wallets = setupSelect("Default wallet", names.map(n => [n, n]), currentWallet());
    if (!names.length) wallets.wrap.append(el("div", "note", "No connected wallets."));
    wallets.select.disabled = !names.length;
    wallets.select.onchange = () => { if (walletNames().includes(wallets.select.value)) chooseWallet(wallets.select.value); };
    const network = setupSelect("Network", NETS.map(n => [n, n]), state.ready?.network);
    const result = el("div", "note"); result.setAttribute("role", "status");
    const review = setupButton("Open confirmation", () => link?.postMessage({ t: "review" }));
    review.hidden = true;
    network.select.disabled = !state.ready;
    network.select.onchange = async () => {
        network.select.disabled = true;
        result.textContent = "Requesting the network change…";
        const r = await networkChange(network.select.value, message => { result.textContent = message; review.hidden = false; });
        review.hidden = true;
        result.textContent = r.ok ? "Network updated." : (r.message || "Network was not changed.");
        if (!r.ok && state.ready) network.select.value = state.ready.network;
        network.select.disabled = !state.ready;
    };
    box.append(wallets.wrap, network.wrap, result, review);
    box.append(setupButton("Run setup again", async () => {
        extensionPrefs.setup = 0;
        try { await savePrefs(); closeOverlay(); showSetup(); } catch { toastMsg("Could not save setup progress."); }
    }));
    return box;
}

async function renderEnginePreferences(container, group) {
    const tor = group === "tor";
    const label = tor ? "Chain Tor" : "Payment defaults";
    container.replaceChildren(el("div", "note", "Loading " + label.toLowerCase() + "…"));
    const reply = await read({ intent: "status", sections: ["settings"] });
    if (!container.isConnected) return;
    container.replaceChildren();
    const saved = reply?.ok && reply.data?.settings;
    if (!saved) {
        container.append(el("div", "note", reply?.message || reply?.text || "Connect to the wallet to load " + label.toLowerCase() + "."),
            setupButton("Retry " + label.toLowerCase(), () => renderEnginePreferences(container, group)));
        return;
    }
    const prefs = tor ? [
        ["Chain Tor", [["true", "On"], ["false", "Off"]], String(saved.tor), "chain_tor", v => ({ on: v === "true" })],
    ] : [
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
    if (tor) container.append(el("p", "note", "Chain Tor routes remote RPC and indexer traffic. Turning it off requires the policy password."));
}

async function renderModelTor(container) {
    container.replaceChildren(el("div", "note", "Loading Model Tor…"));
    const result = await settingsRequest("model_get");
    if (!container.isConnected) return;
    container.replaceChildren();
    if (!result.ok || typeof result.settings?.tor !== "boolean") {
        container.append(el("div", "note", result.message || "Model Tor unavailable."), setupButton("Retry Model Tor", () => renderModelTor(container)));
        return;
    }
    const { wrap, select } = setupSelect("Model Tor", [["true", "On"], ["false", "Off"]], String(result.settings.tor));
    const status = el("div", "note");
    status.setAttribute("role", "status");
    let saved = select.value;
    select.onchange = async () => {
        select.disabled = true;
        const r = await settingsRequest("model_tor", { on: select.value === "true" });
        if (r.ok) saved = String(r.settings.tor);
        select.value = saved;
        status.textContent = r.ok ? "Model Tor saved." : (r.message || "Could not save Model Tor.");
        select.disabled = false;
    };
    container.append(wrap, el("p", "note", "Applies to remote model calls. Local models and zkAPI keep their own connections."), status);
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
