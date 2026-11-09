# WinSol

WinSol is the Chrome extension for the AI-assisted wallet. You type a request, attach an invoice or paste a link in the side panel, answer the AI's questions, and approve the payment in a separate approval window. WinSol keeps your keys in an encrypted vault and signs only what it has decoded and shown you.

It talks to the pipeline and the policy engine through `winsol-bridge`, a small local program. WinSol itself makes no network requests. Testnets only: Sepolia and a local anvil chain.

The protocol is in [docs/extension/PROTOCOL.md](../docs/extension/PROTOCOL.md) and the design in [docs/extension/ARCHITECTURE.md](../docs/extension/ARCHITECTURE.md).

## What you need

| Tool | Why |
|---|---|
| Node 20 or later | Builds the extension and runs the mock clients |
| Rust (`cargo`) | Builds `winsol-bridge` |
| Chrome 116 or later | Runs the extension |

## Build and load

```sh
cd extension
npm ci
npm run build
```

Open `chrome://extensions`, turn on Developer mode, click "Load unpacked" and pick `extension/dist`. The extension ID is pinned by the `key` in `public/manifest.json`, so it is always `lhnbannbljhjgckbfmjdlgjhjdfeghjo`.

## Install the bridge

```sh
cd extension/bridge
./install.sh
```

The script builds `winsol-bridge`, registers it with Chrome for WinSol's ID only, and creates `~/.winsol` with mode `0700`. Chrome starts the bridge when WinSol opens. The bridge then listens on `~/.winsol/pipeline.sock` and `~/.winsol/engine.sock` and writes a token for each next to it. Remove it with `./install.sh --uninstall`.

## Try it with the mock pipeline and engine

The real pipeline and engine don't have socket clients yet (see [ISSUES](../docs/extension/ISSUES.md) I1 and I2). Two mock clients stand in for them:

```sh
npm run mock:engine
npm run mock:pipeline
```

Then, in Chrome:

1. Open WinSol's options page, create a wallet, write down the 12 words and confirm three of them.
2. Under Accounts, register the account with the engine as `savings`.
3. Click the WinSol icon to open the side panel and type `pay alice 0.01 eth`.
4. The approval window opens. Check the address and amount, enter the vault password and press YES.

The mock engine reports the payment as sent without a chain. To publish for real, start `anvil`, fund the WinSol account with `cast rpc anvil_setBalance <address> 0xDE0B6B3A7640000`, and run the engine mock with `ANVIL_URL=http://127.0.0.1:8545 npm run mock:engine`.

Add `#attack=<mode>` to a payment to make the mock engine misbehave and watch WinSol block it:

| Mode | The engine… | WinSol blocks with |
|---|---|---|
| `redirect` | pays a different address than the summary shows | `transfer_mismatch` |
| `inflate` | sends 10 times the amount | `transfer_mismatch` |
| `chain` | signs for chain 1 | `chain_mismatch` |
| `calldata` | hides an ERC-20 transfer in a plain payment | `transfer_has_data` |
| `gas` | sets a huge gas fee | `gas_ceiling` |
| `expired` | sends an already expired request | `expired` |
| `book` | moves a saved name to a new address | `book_conflict` |
| `replay` | reuses nonce 0 | `nonce_reused` (on the second payment) |

## Tests

```sh
npm test
cd bridge && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

`npm test` runs the vault and core tests, then an end-to-end test that starts the real `winsol-bridge`, both mock clients and WinSol's core in Node. It covers a payment, a batch, an unknown payee, the policy password, every attack mode above and an invoice with a typed confirmation. The end-to-end test needs `cargo`. No key or seed phrase is stored in the repo: tests generate them at runtime.

## Where your data goes

| Data | Stays in | Leaves to |
|---|---|---|
| Keys and seed | WinSol's encrypted vault | Nowhere |
| Vault password | Your typing, for one signature | Nowhere |
| Policy password | Your typing | The engine, once, to override a cap |
| Chat, files, links | WinSol and the local pipeline | Whatever the pipeline is set up to use |
| Signed transactions | WinSol | The engine, which publishes them through its RPC |
