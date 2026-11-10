# WinSol: Decisions

Newest at the bottom. One entry per decision: what we chose and why.

### D1. WinSol is the user interface; keys live in its vault (2026-11-10)
- **Choice:** the extension is where the user types, uploads files, pastes links, answers questions and approves payments. It also holds the keys in an encrypted vault and signs. The engine keeps policy, builds the unsigned transaction with `cast mktx --raw-unsigned` and publishes with `cast publish`.
- **Why:** one place for the user, and the key never sits on disk in a form `cast` or the pipeline can read.

### D2. The final YES/NO is a separate approval window, never chat text (2026-11-10)
- **Choice:** typing "yes" in the chat only answers the pipeline's questions. Money moves only from a YES button in the approval window, which is built from engine data and WinSol's own decoding.
- **Why:** chat text comes from an LLM that reads untrusted documents. A fake "approved" message or a reworded question could otherwise turn a "yes" into a payment.

### D3. `winsol-bridge` exposes Unix sockets the other components connect to (2026-11-10)
- **Choice:** a small Rust program is WinSol's Native Messaging host. It listens on `pipeline.sock` and `engine.sock` in `~/.winsol`, authenticates each client with a per-role token, and forwards messages to and from the extension.
- **Why:** an extension can't listen for connections. Sockets let the pipeline and engine teams connect whenever they're ready, and let the pipeline run as its own OS user (it isn't started by Chrome).
- **Rejected:** `localhost` HTTP or WebSocket (any local process and, through CSRF or DNS rebinding, web pages can reach it); one Native Messaging host per component (Chrome would start the pipeline as the browser's user).

### D4. The extension makes no network requests (2026-11-10)
- **Choice:** `connect-src 'none'`, no host permissions. URLs go to the pipeline as text; chain reads and broadcasts happen in the engine.
- **Why:** the component holding the keys can't leak them, and the user's data reaches no extra provider.

### D5. No unlocked session: the vault password is asked for each approval (2026-11-10)
- **Choice:** the vault is decrypted inside one signing call and wiped after. There is no "unlocked" state kept in memory or `chrome.storage.session`.
- **Why:** a service worker restart, a bug or another page can't find a decrypted key. One approval may sign many transactions, so a multi-payee run still needs one password.
- **Cost:** about a second of scrypt per approval.

### D6. Transfers and `payChunk` only (2026-11-10)
- **Choice:** the extension signs plain ETH transfers and `payChunk` batches (to the payer itself under EIP-7702, or to an allowlisted BatchPayer). Everything else is refused.
- **Why:** these are the only transactions the engine sends for payments today, and refusing unknown calldata rules out blind signing. Hub calls, ERC-20 approvals, EIP-7702 authorizations and fee replacements come later (ISSUES).

### D7. Stack: TypeScript, Vite, Preact, noble/scure, viem, valibot, idb (2026-11-10)
- **Choice:** strict TypeScript built by Vite into an MV3 extension; Preact for the UI; `@noble/hashes` (scrypt), `@scure/bip39`, `@scure/bip32` and `viem` for keys and transactions; `valibot` for schemas; `idb` for IndexedDB.
- **Why:** small, audited or widely used libraries with few dependencies; everything is bundled because MV3 forbids remote code.

### D8. Brutalist UI with a bundled monospace font (2026-11-10)
- **Choice:** black on off-white, thick borders, no rounded corners, IBM Plex Mono shipped inside the extension, one red accent for danger.
- **Why:** the product's look, and a plain layout leaves little room for misleading UI. Bundling the font keeps D4.

### D9. Liquid glass on midnight, with a 60/30/10 palette (2026-11-10)
- **Choice:** frosted glass panes (`backdrop-filter` blur and saturation, a top highlight, a soft specular sheen) over a midnight canvas with a fixed lime bloom and light rays. Colours: midnight `#0B0B0C` about 60% (canvas), white `#FFFFFF` about 30% (text, glass, user bubbles), lime `#C6F432` about 10% (the one primary action per view, live status dots, the glow). Instrument Serif for display type with an italic lime accent word; IBM Plex Mono for labels, addresses and amounts. Both fonts are bundled (Latin subsets only).
- **Danger without a fourth colour:** warnings, blocked requests and risky steps use an inverted solid-white card with black text. Lime only ever marks the safe, intended action, so a lime button is never the risky one.
- **Why:** the product's look; the inverted card keeps alerts unmistakable on a dark glass UI without diluting the palette.
- **Supersedes:** D8.

