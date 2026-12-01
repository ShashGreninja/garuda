# Privacy and information flows

The brief scores what stays under the user's control, what each external party can see, and
why anything needs to be shared. Fill the flow table first, then the items.

## Flow table

One row per party. "Sees" means anything it receives or can infer (prompt text, names,
addresses, amounts, balances, IP, timing, user agent, which wallet). "Needed?" says why, or
that it isn't.

| Party | When it is contacted | Sees | Needed? | Control that limits it | Verdict | Evidence |
|---|---|---|---|---|---|---|
| Local Ollama | | | | | | |
| Remote model (Groq, OpenAI, OpenRouter, `custom` URL; TUI and extension) | | | | | | |
| RPC provider (presets and user-added) | | | | | | |
| ENS resolution (through RPC) | | | | | | |
| Web pages fetched by the web reader | | | | | | |
| Hugging Face (classifier download) | | | | | | |
| Uniswap Trading API (`offchain/rates.py`: superseded, nothing calls it; confirm and mark N/A) | | | | | | |
| Uniswap QuoterV2 on Sepolia through the RPC provider (`rate`, `rates.rs`) | | | | | | |
| Chain indexer (default third-party host, JSON-RPC or GraphQL, Cloudflare Access; INADEQUACIES 77-79) | | | | | | |
| Chrome: the extension's `chrome.storage.local`, other extensions, the browser profile | | | | | | |
| Payees (from on-chain data and EIP-681 links) | | | | | | |
| The public chain (anyone) | | | | | | |
| Keeper / executor | | | | | | |
| Local logs, `pipeline.log`, `wallet-host.log`, flow traces, SQLite tables (`chain_transfers` included), `responses`, `~/wallet-exports` | | | | | | |

## Items

| ID | Item | Verdict | Evidence |
|---|---|---|---|
| **KEY** | **Keys and secrets** | | |
| KEY.1 | Private keys and seed phrases never reach model inputs, external requests or logs | | |
| KEY.2 | Keystore and policy passwords never reach the pipeline, a model, a log or the `responses` table | | |
| KEY.3 | Remote API keys (`<provider>.key`, env vars, both front ends) never logged or sent anywhere but their endpoint | | |
| KEY.4 | The indexer's `CF_ID`/`CF_SECRET` never logged, stored or sent anywhere but the indexer | | |
| **MASK** | **Remote model masking** | | |
| MASK.1 | `CloudMasker` covers names, addresses, ENS names, amounts tied to people, and text inside documents and pages | | |
| MASK.2 | The user's consent to go remote is asked per role and enforced; the status badge is accurate | | |
| MASK.3 | A fallback to remote with `on_fail: auto` can't send unmasked content (the wallet now always sends `fallback: null`; check `wallet-host` and the extension's local-model fallback, Extension D159) | | |
| **NET** | **Network-level leaks** | | |
| NET.1 | The web reader's fetches reveal intent (which invoice, which merchant) to the site and to DNS | | |
| NET.2 | RPC provider links the user's IP to every address and balance it asks about | | |
| NET.3 | Exfiltration from the pipeline child to any host on port 443 (Landlock by port), for both front ends' children | | |
| NET.4 | The indexer learns every wallet address on each sync (INADEQUACIES 78), and the 30 s skip | | |
| **CHAIN** | **Public chain data** | | |
| CHAIN.1 | Calldata and events: do they carry names, tags, memos, invoice data or anything beyond what the payment needs? | | |
| CHAIN.2 | Batch payments link all payees in one transaction to one payer | | |
| CHAIN.3 | EIP-7702 delegation and recurring schedules reveal patterns (who, how much, how often) | | |
| CHAIN.4 | EIP-681 request links: what they reveal to whoever receives them | | |
| **LOG** | **Logs and storage** | | |
| LOG.1 | What the daemon writes (requests, `request_meta`, `responses`, receipts, attachments) and who can read it | | |
| LOG.2 | `pipeline.log` (stderr) and tracebacks: prompt text, document text, addresses | | |
| LOG.3 | Retention: can the user see and delete what is kept (incl. chain rows, saved browser chats, exports, traces)? | | |
| LOG.4 | Saved browser conversations (Extension 73): what they hold, who can read them | | |
| **ZK** | **The brief's zkAPI question** | | |
| ZK.1 | If model calls were paid through zkAPI's unlinkable payments, what would still link requests (IP, timing, wallet address, prompt content, model choice)? | | |
| ZK.2 | What extra protection would prompt content, identity and traffic patterns need? | | |
| **CTRL** | **User control and independence** | | |
| CTRL.1 | The core flow (plan, check, approve, sign, send) runs with no team-operated service | | |
| CTRL.2 | Which providers are required vs optional: Ollama, remote model, RPC, Playwright, Hugging Face, the chain indexer, Chrome | | |
| CTRL.3 | No team-held keys and no server with signing authority (the brief's eligibility gate) | | |
