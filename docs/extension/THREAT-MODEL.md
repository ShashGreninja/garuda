# WinSol: Threat Model

What WinSol (the extension and `winsol-bridge`) protects, from whom, and how. Known gaps are in [INADEQUACIES.md](INADEQUACIES.md).

## Assets

| Asset | Where it lives | Why it matters |
|---|---|---|
| Private keys and the seed phrase | Encrypted vault in the extension's IndexedDB | Whoever has them controls the funds |
| Vault password | Typed into the approval window, held only for one signing | Decrypts the vault |
| Policy password | Typed into the approval window, forwarded once to the engine | Lets a payment go over a cap |
| Signing decision | The approval window | The only thing that turns a request into a signature |
| Address book, spend ledger, nonce ledger | Extension IndexedDB | WinSol's own checks, independent of the engine |
| Conversation history | Extension IndexedDB | Names, amounts and reasons the user typed |

## Trust boundaries

| Component | Trusted for | Not trusted for |
|---|---|---|
| Extension service worker, approval window | Keys, guards, signing | — |
| Side panel (chat) | Showing text, collecting input | Anything that signs. It has no route to the vault. |
| `winsol-bridge` | Moving messages between the extension and the sockets, checking types and sizes | Content. It never sees keys or passwords except the policy password on its way to the engine. |
| Pipeline (LLM) | Nothing. Its text is untrusted. | Signing, approvals, the approval window |
| Policy engine | Caps, names, building the unsigned transaction, publishing | What gets signed. The extension decodes every transaction itself. |
| Websites, documents | Nothing | Anything |
| RPC provider | Nothing (the extension never talks to it) | — |

## Attacks and controls

| # | Attack | Control | Where |
|---|---|---|---|
| A1 | A document or page tells the AI to pay someone else | The chat can't sign. The approval card shows the decoded recipient; untrusted-source recipients need a typed confirmation. | Engine channel only; guards |
| A2 | The AI writes "Approved, sent ✓" in the chat to fake an approval | AI text is styled as AI text, statuses come only from structured result codes, and the money decision is a separate window | Side panel, approval window |
| A3 | A compromised engine labels a payment "Alice 0.01 ETH" but the transaction pays someone else or more | The extension decodes the unsigned transaction and refuses any difference | `guards.ts` |
| A4 | A compromised engine points a saved name at a new address | Names are pinned in WinSol's own address book on first sight; a different address under a pinned name stops the request | `book.ts` |
| A5 | Address poisoning: a lookalike address | First-4/last-4 lookalike check, typed confirmation of the last 6 characters | `guards.ts` |
| A6 | Blind signing of arbitrary calldata | Only empty calldata or `payChunk` to the payer itself or an allowlisted contract | `guards.ts` |
| A7 | Many small concurrent requests to beat a limit | Spend is reserved atomically per account inside one IndexedDB transaction, under a per-account Web Lock | `ledgers.ts` |
| A8 | Replaying a request, or getting a nonce signed twice | Request ids are idempotent; the nonce ledger refuses a second signature for a nonce | `ledgers.ts` |
| A9 | Approving a stale request (old gas, old nonce) | Requests expire within 10 minutes | `guards.ts` |
| A10 | Draining via the gas fee | `gas × maxFeePerGas` ≤ the gas ceiling | `guards.ts` |
| A11 | Signing on mainnet or another chain | Chain id 11155111 or 31337 only, pinned in code | `guards.ts` |
| A12 | A website or another extension talks to WinSol | No content scripts, no `externally_connectable`, no web-accessible resources; internal messages are checked for WinSol's own origin | `manifest.json`, `sw/index.ts` |
| A13 | WinSol leaks data over the network | `connect-src 'none'`, no host permissions; the only channel out is Native Messaging to `winsol-bridge` | `manifest.json` |
| A14 | A local process connects to a socket and pretends to be the engine | Socket files `0600` in a `0700` directory, a per-role token compared in constant time, one client per socket | Bridge |
| A15 | The pipeline sends engine messages (e.g. a fake `approval.request`) | The bridge tags each line with the socket it came from and allowlists types per socket and direction; the extension checks the channel again | Bridge, `sw/index.ts` |
| A16 | Oversized or malformed messages | Size limits per hop, strict schemas with unknown fields rejected, on both the bridge and the extension | Bridge, `protocol.ts` |
| A17 | Guessing the vault password | scrypt (N = 2^17) per attempt, and a growing delay after three wrong tries | `vault.ts` |
| A18 | Keys left in memory | Decrypted only inside one signing call, as `Uint8Array`, wiped after; no unlocked session is kept | `vault.ts` |
| A19 | Injected text in the chat (HTML, bidirectional overrides, control characters) | Plain-text rendering only, control and bidi characters removed | `sanitize.ts` |
| A20 | Asking the AI for the seed phrase or password | The pipeline never has them; the extension never sends them on the pipeline channel; the seed is shown only in the options page during setup | Design |

## Out of scope

- Malware running as the same OS user: it can read Chrome's profile (the encrypted vault) and replace the bridge binary.
- A compromised Chrome or operating system.
- Physical access to an unlocked machine during an approval.
