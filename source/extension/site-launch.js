// This runs in Chrome's isolated world on the local Garuda demo page.
if (location.origin === "http://localhost:4321" && location.pathname === "/demo/") {
    const button = document.getElementById("open-chrome-wallet");
    const help = document.getElementById("open-chrome-wallet-help");
    if (button && help) {
        button.addEventListener("click", async (event) => {
            if (!event.isTrusted) return;
            // Tell the page's fallback handler that the extension handled the click.
            event.preventDefault();
            help.hidden = true;
            try {
                const reply = await chrome.runtime.sendMessage({ type: "open_wallet_panel" });
                if (reply?.ok === true) return;
            } catch {
                // Reloading the extension can invalidate a script in an open tab.
            }
            help.hidden = false;
        }, { capture: true });
    }
}
