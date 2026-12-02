# STRIDE per trust boundary

For each boundary, answer all six threats. **S**poofing, **T**ampering, **R**epudiation,
**I**nformation disclosure, **D**enial of service, **E**levation of privilege.
Each cell: `PASS file:line`, `FAIL <finding ID>` or `N/A reason`.

| ID | Boundary | S | T | R | I | D | E |
|---|---|---|---|---|---|---|---|
| B1 | User (typed text) → wallet TUI | | | | | | |
| B2 | Pasted text, attached files, web pages → pipeline readers | | | | | | |
| B3 | Wallet ↔ pipeline child (stdin/stdout JSON lines, `PIPELINE-STDIO.md`) | | | | | | |
| B4 | Pipeline → local Ollama (`127.0.0.1:11434`) | | | | | | |
| B5 | Pipeline → remote model endpoint (Groq, OpenAI, OpenRouter, `custom` OpenAI-compatible) | | | | | | |
| B6 | Pipeline `query` → wallet relay → engine (`context`, `schema`, `recent` only) | | | | | | |
| B7 | Wallet / any `pe-clients` process → `engine.sock` (`ENGINE-SOCKET.md`) | | | | | | |
| B8 | Engine → user: approval cards, confirms, secret prompts (what is shown vs what is signed) | | | | | | |
| B9 | Engine → keystore and signing (`daemon/sign.rs`) | | | | | | |
| B10 | Engine → RPC provider (presets and user-added, chain ID pin) | | | | | | |
| B11 | Engine → `cast` subprocess (arguments, environment) | | | | | | |
| B12 | Engine → ENS lookups | | | | | | |
| B13 | Engine ↔ `store.json`, SQLite tables, attachments on disk | | | | | | |
| B14 | Executor key (daemon `autopay.rs`) → contracts (the keeper bot was removed in D131) | | | | | | |
| B15 | Payee or stranger → contracts on chain | | | | | | |
| B16 | Install and setup scripts (`setup-engine-user.sh`, systemd unit, `/opt/ef-pipeline`, native-host installers) → system | | | | | | |
| B17 | Web pages and other extensions → the extension's service worker and pages | | | | | | |
| B18 | Extension service worker ↔ `wallet-host` (native messaging frames) | | | | | | |
| B19 | `wallet-host` → engine.sock (setgid `pe-clients`; `action` templates, reads, answers) | | | | | | |
| B20 | `wallet-host` ↔ its pipeline child (CaMeL session, outcome codes back) | | | | | | |
| B21 | Web page → WebSocket dev bridge (`ws://127.0.0.1:8787`) → engine.sock | | | | | | |
| B22 | Engine → chain indexer (JSON-RPC / GraphQL, Cloudflare token) and its data → history, SQL, UI | | | | | | |
| B23 | Engine → Uniswap QuoterV2 on Sepolia (`rate`, `cast call`) | | | | | | |
| B24 | Wallet / host → local files: model key files, exports, flow traces, `wallet-host.log`, `chrome.storage.local` | | | | | | |

Notes for each boundary (data that crosses, who controls it, the control that protects it):

| ID | Notes |
|---|---|
| B1 | |
| B2 | |
| B3 | |
| B4 | |
| B5 | |
| B6 | |
| B7 | |
| B8 | |
| B9 | |
| B10 | |
| B11 | |
| B12 | |
| B13 | |
| B14 | |
| B15 | |
| B16 | |
| B17 | |
| B18 | |
| B19 | |
| B20 | |
| B21 | |
| B22 | |
| B23 | |
| B24 | |
