/* Loaded in <head>, before first paint, so the page never opens in the wrong theme. */
(function () {
    try {
        var t = localStorage.getItem("theme");
        if (t === "light" || t === "dark") document.documentElement.dataset.theme = t;
    } catch (e) { /* storage blocked: follow the system setting */ }
})();
