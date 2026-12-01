# zkAPI Anvil test report — 2026-12-01

## Scope and isolation

Tests ran against the local Anvil chain, ID 31337, using `zkapi-clientd-anvil`, the `~/.config/zkapi-clientd-anvil` profile, and the wallet's isolated XDG config from the Claude scratchpad. The real `~/.config/zkapi-clientd` and `~/.config/wallet` profiles were not used. No private keys or seed phrases were read or handled. No product or test source files were changed.

The wallet is still running under `strace -f` for W11. Anvil and the local zkAPI stack were running at the end of the session. The active test profile is left with a reserved withdrawal; see the W11 section before resuming.

## Results

| Test | Result | Evidence |
|---|---|---|
| G21 — Top up | **Passed** | Withdrew the old 0.004 ETH note to the payment address, then deposited a new 0.006 ETH note. The deposit endpoint reported `phase: active`, `amount: 6000000` gwei and the wallet said “Deposit of 0.006 ETH is active.” Withdrawal transaction: `0xcdb9e2b20fe581e0ec46f8d0da734f7c5d05ea06c57e301a1fe0b0a98a44efda` (successful receipt). Deposit transaction: `0xbc76b3a629edb3d078f1374651507c926a09a4fed7d22e9c359dd8656126042c` (successful receipt). Fee drift meant additional small test-fund transfers were needed before the deposit could proceed. |
| Withdraw everything — dev 9 | **Passed** | Withdrew the full 0.006 ETH note to `0xa0Ee7A142d267C1f36714E4a8F75612F20a79720`. The endpoint reached `phase: complete`, `private_balance: 0`; the recipient balance rose from 10000.004 to 10000.010 ETH. Transaction: `0xe90f8f4b666216204e2415b875c1c23dbffa1439af94234b1b8961a55e4ff088` (successful receipt). |
| E19b — Return all to dev 8 | **Passed** | After adding 0.0002 test ETH so the payment address could cover the fee, returned all public ETH to `0x23618e81E3f5cdF7f54C3d65f7FBC0aBf5B21E8f`. The endpoint reached `phase: complete`; the wallet said “The public ETH was returned.” The recipient received `201390989316736` wei, net of the fee. Transaction: `0x396429e24e7a91ba3a9b84ccb8499ec0864ecd52338f864348e8df2744683a4c` (successful receipt). |
| F20 — Fund from panel | **Passed** | Sent 0.0035 ETH to the payment address, used [F] to deposit 0.003 ETH, and approved on the visible policy-password card. The endpoint reported `phase: active`, `amount: 3000000` gwei; the wallet said “Deposit of 0.003 ETH is active.” Deposit transaction: `0xbf33a0c4655df109b00f80077ab1ac5cbff83bce721bfdc6a2b7e88f895b75dc`. |
| I25 — Onboarding step 6 | **Passed** | Step 6 appeared when the optional zkAPI components were installed. `skip` left zkAPI off. On a second onboarding run, `set up` enabled zkAPI and the client and companion started. |
| J26 — Wallet restart | **Passed** | Restarted the wallet with its existing args and environment while keeping Anvil and the stack running. zkAPI came back on; the 0.003 ETH private note remained active. |
| W11 — Reserved withdrawal, restart, and advanced menu | **Incomplete** | [W] quoted a withdrawal of note #3 (2,992,618 gwei) to dev 9; Esc left it reserved. On restart, client startup failed with `a private withdrawal is reserved; complete wallet recovery`, and mode turned off. [M] accepted the policy password and launched `zkapi-clientd config --menu` in the same terminal. Selecting “Withdraw private balance” showed the saved amount, destination, and funded fee. Fee drift prompted “Network fees increased; review the updated maximum.” After another Enter, the CLI exited to the wallet. Dev 9's balance remained 10000.010 ETH, so no payout was observed. The cause is not established. |

## W11 trace findings

The wallet was launched under `strace -f -s 256 -tt` with trace output at `/tmp/zkapi-w11-20261201.strace` (mode 0600). A sanitized scan found three `POST /admin/withdrawal/quote` requests and one `POST /admin/withdrawal/approve`; each received HTTP 200. No non-200 response or JSON error body was found in the traced reads. This does not explain why the menu did not complete the withdrawal.

The trace may contain terminal input, including the test policy password. Do not print it, commit it, or copy it into this report. Inspect only with a sanitizer; remove it after the W11 investigation is complete.

One accidental chat input occurred while starting W11: `w` was typed before opening F7, so it became part of a model prompt. The request timed out with `E_MODEL_UNAVAILABLE` and stated “Nothing was sent.” The private note then showed 2,992,618 gwei, down from 3,000,000 gwei. The later W11 quote used that remaining balance. No withdrawal payout was made during this accidental prompt.

## Rust checks

- `cargo fmt --all --check`: exit 0; emitted three `Failed to create stream fd: Operation not permitted` diagnostics.
- `cargo clippy --workspace --all-targets -- -D warnings`: exit 0; emitted the same diagnostics.
- `cargo test -p wallet`: interrupted with Ctrl+C (exit 130) after tests exceeded 60 seconds. The run started 123 tests. Failures appeared in `helper::tests::the_install_must_be_owned_and_not_writable`, several `server_manager` tests, `tests::security_warnings_duplicates_and_the_tag_picker`, `zkapi_admin` tests, `zkapi_proxy` interface tests, `zkpanel::tests::every_money_move_is_quoted_then_authorized_then_followed_to_the_end`, and `tests::the_mouse_and_the_attach_popup`. Multiple onboarding, preferences, and wallet interaction tests were still running after 60 seconds. This run is incomplete; investigate in a normal test environment before drawing conclusions.

The unfinished Go change under `zkapi_test/source/zkapi-clientd/cmd/zkapi-clientd/configured_runtime*.go` was not built or tested, as instructed.

## Resume instructions for the next Codex

1. Resume W11 only. Do not start another Anvil or stack while the existing local processes may still be alive. Check chain ID 31337 and the existing wallet/stack processes first.
2. The wallet is attached to TUI socket `/run/user/1000/tui-w4.sock`; its process is running under `strace`. The current wallet mode is off because client startup rejected the reserved withdrawal. The client service is not running, so `/admin/withdrawal` may be unavailable until recovery is resumed.
3. Before attempting any approval or retry, re-establish the saved withdrawal state and check the receipt and dev 9 balance. The previous quote targeted dev 9, but no payout was observed; do not assume whether the reserved quote still exists.
4. Use the trace only through a sanitizer. Confirm whether the HTTP 200 response to `/admin/withdrawal/approve` contained a saved `withdrawal_pending` state or an error, and correlate it with the CLI output. Never display or retain terminal-input contents.
5. Do not use the real profiles or mainnet. Only type the throwaway policy password when its authorization card is visibly displayed. Do not build the unfinished Go change.
