# WinSol: What It Does Not Promise

Known limits, not bugs. Each says what would fix it.

1. **Malware running as the user wins.** It can copy the encrypted vault out of Chrome's profile and guess the password offline (scrypt N = 2^17 slows it, nothing stops it), replace the `winsol-bridge` binary, or edit the Native Messaging host manifest. **Fix:** a hardware wallet behind the same approval flow, or OS keychain storage for the vault key.
2. **JavaScript can't guarantee wiping.** WinSol wipes every key and seed buffer it owns, but the password is a JS string, and library internals or the garbage collector may keep copies until memory is reused. **Fix:** signing in a separate native process or a hardware wallet.
3. **The engine's labels are trusted for names and caps, not for what's signed.** A compromised engine can't change a recipient or amount without WinSol blocking it, but it can mislabel a one-off payee, or misreport cap usage and the balance. Pinned names in WinSol's address book catch a known name moving; a fresh name is pinned on first sight (trust on first use). **Fix:** confirm a new pinned name in WinSol before its first payment.
4. **A first payment to a brand-new address only gets a warning.** WinSol requires a typed confirmation for lookalikes and for addresses from documents, not for every new address. **Fix:** an option to require typed confirmation for every unsaved address.
5. **Spend ceilings count only what WinSol signed.** Transfers from other wallets with the same key aren't seen. **Fix:** read the account's history from an indexer (which adds a provider).
6. **Batch targets other than the payer itself must be allowlisted by hand.** WinSol can't check that an allowlisted address really is a BatchPayer owned by the user, because it makes no network calls. **Fix:** the engine sends the contract's code hash and WinSol checks it against the embedded BatchPayer bytecode hash.
7. **The approval window can be covered.** Another window on top of it, or a screen-sharing attacker, isn't something an extension can detect. YES needs the vault password and NO is the default focus, which limits accidental approvals.
8. **Mocks aren't the real components.** The end-to-end test proves WinSol's half of the protocol against the mock pipeline and mock engine. The real ones still need their clients (ISSUES I1, I2).
9. **Expiry is the engine's clock against WinSol's.** A large clock difference between the two makes requests expire early or late. Both run on the same machine, so this only matters with a broken system clock.
