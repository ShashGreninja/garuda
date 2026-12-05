// This runs in Chrome's isolated world on the local Garuda demo page.
if (location.origin === "http://localhost:4321" && location.pathname === "/demo/") {
    const button = document.getElementById("open-chrome-wallet");
    const status = document.getElementById("open-chrome-wallet-status");
    if (button && status) {
        button.hidden = false;
        button.addEventListener("click", async (event) => {
            if (!event.isTrusted) return;
            status.textContent = "";
            try {
                const reply = await chrome.runtime.sendMessage({ type: "open_wallet_panel" });
                if (reply?.ok === true) return;
            } catch {
                // Reloading the extension can invalidate a script in an open tab.
            }
            status.textContent = "Open AI Wallet from Chrome’s Extensions menu.";
        });
    }
}
