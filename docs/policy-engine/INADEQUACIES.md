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
