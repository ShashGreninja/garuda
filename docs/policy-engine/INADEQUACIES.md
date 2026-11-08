# Policy Engine: What It Does Not Promise

These are known limits, not bugs. Each one says what would fix it.

1. **The store can be tampered with.** `store.json` is a plain local file. Anything running as the user can edit caps, add payees or replace the password hash. The password stops someone going *through the CLI*. It doesn't stop malware, or an AI agent with shell access as the same user. **Fix:** an OS keychain, or a separate privileged signer process. Until then, the agent must not have file access to the store or the keystore.
2. **Weekly totals only count this engine's sends.** Transfers from other wallets or tools are invisible to the cap. **Fix:** read history from an indexer.
3. **Unlisted payees have no cap.** Declining to save a payee is always allowed, and the approval screen only warns. **Fix:** a default cap for unlisted payees (see [ISSUES.md](ISSUES.md) I4).
4. **ETH transfers only.** No ERC-20 tokens, contract calls or other chains beyond Sepolia and anvil.
5. **A forgotten policy password can't be recovered.** The only way out is deleting the store and re-entering payers and payees.
6. **RPC reads are trusted.** Balance and gas figures on the approval screen come from the RPC provider, which could misreport them. It can't alter what gets signed.
7. **The approval screen guards against a bad extraction, not a compromised machine.** If the terminal or the `cast` binary is compromised, what's displayed and what's signed can differ.
8. **Gas isn't capped.** Caps cover the value sent. Gas is shown, but no limit applies to it.
9. **No concurrency beyond one machine.** The file lock covers runs on this machine only.
10. **Sub-gwei precision is conservative.** Cedar compares in gwei: amounts are rounded up and caps rounded down. A payment within a gwei of its cap may be flagged as over it.
11. **A send that fails before broadcast still counts toward the weekly cap.** The ledger entry is written before `cast send`. If signing, gas estimation, or the RPC fails, the engine can't prove nothing reached the chain, so the entry stays pending and keeps counting. **Fix:** a reconcile command that checks the nonce or mempool, or a password-protected way to clear a pending entry.
12. **Receipt parsing depends on Foundry's output.** `send()` expects cast 1.9.0's `--json` fields: `transactionHash`, `blockNumber`, `gasUsed`, `status`. A cast upgrade can break parsing after the transaction was broadcast, leaving the ledger entry pending. **Fix:** pin Foundry for demos and CI, or read `eth_getTransactionReceipt` directly.
13. **The payee name comes from the store.** A tampered `store.json` can point a familiar name at a different address. The screen shows the full address so the user can check it, but a user who reads only the name can be misled. **Fix:** require address confirmation when a payee's address changes, or pin the name-to-address mapping in a signed record.
14. **`cast send` errors on stderr are not redacted.** `send()` inherits stderr so cast can prompt for the keystore password, which means a cast error that echoes the RPC URL reaches the terminal (or a redirected log) with any API key in it. Errors from the other cast calls are redacted to `scheme://host[:port]` (D20). **Fix:** capture stderr and redact it, with the password prompt moved to `/dev/tty` or `ETH_PASSWORD`, or use a provider whose key isn't in the URL (`--rpc-headers`).
15. **A keyed RPC URL is still readable by the same user.** `ETH_RPC_URL` keeps it out of `ps`, but `/proc/<pid>/environ` is readable by the same OS user while cast runs. **Fix:** same as the store's limit: run signing as a separate user or process.
16. **A multi-payee `pay` is not atomic.** Payments are sent one at a time. If one fails or reverts, the run stops: the payments before it stay sent and the ones after it are not sent, so the user may have to re-run a smaller file. **Fix:** send the batch through one contract call (f020201) or one EIP-7702 transaction.

