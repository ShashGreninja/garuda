/* Loaded in <head>, before first paint, so the page never opens in the wrong theme. */
(function () {
    try {
        chrome.storage.local.get("extension_prefs").then(function (r) {
            var t = r.extension_prefs && r.extension_prefs.theme;
            if (t === "light" || t === "dark") document.documentElement.dataset.theme = t;
        });
    } catch (e) { /* storage blocked: follow the system setting */ }
})();
