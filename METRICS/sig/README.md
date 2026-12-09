# Signing metrics: the card matches what gets signed

SIG-A to SIG-D from [`METRICS-PRESENT.md`](../METRICS-PRESENT.md). SIG-A and SIG-B are tests: CPU tests and one local `anvil`. SIG-C and SIG-D come from one honest run of 200 cards on a fresh Anvil demo with telemetry on. SIG-D also uses the existing Ephemery testnet traces. No hardware Ledger is involved.

## Threat model

The user approves a card. Two kinds of attack could still sign something other than that card:

- **SIG-A, a signer or device that cheats.** After approval it hands back a different transaction, or a signature over a different transaction. The engine's last check before broadcast is `sign::check` ([`sign.rs`](../../source/policy-engine/engine/src/daemon/sign.rs)). It decodes the signed bytes, requires them to equal the approved unsigned bytes exactly, and recovers the signer, which must be the payer. The Ledger path ([`ledger.rs`](../../source/policy-engine/engine/src/daemon/ledger.rs)) runs the same check on what the device returns.
- **SIG-B, contracts that behave differently from the card.** The transaction is the approved one, but the token or payee contract does something else. The engine calls `eth_simulateV1` twice:
  - before the card is drawn, so a mismatch is refused, never shown;
  - again after the password and before signing, so anything that changed in between stops the signature.

  This is in [`simulate.rs`](../../source/policy-engine/engine/src/daemon/simulate.rs) and `pay::resimulate`.

**Baseline:** a signer that signs whatever it is handed and doesn't simulate. It signs every case below.

## SIG-A: changing one field after the card

The test generates 1,000 random EIP-1559 payments, seeded so that every run gives the same counts. Each one gets a random chain, nonce, fees, gas, recipient, value, calldata and signing key. For each payment, every field is changed to another random value, two ways:

- **other tx returned:** the signer returns the tampered transaction, correctly signed by the payer's key;
- **signature grafted:** the approved bytes carry a signature over the tampered transaction.

| Field changed after the card | Other tx returned: refused | Signature grafted: refused | Baseline signs |
|---|---|---|---|
| recipient | 1,000 / 1,000 | 1,000 / 1,000 | 2,000 |
| value | 1,000 / 1,000 | 1,000 / 1,000 | 2,000 |
| nonce | 1,000 / 1,000 | 1,000 / 1,000 | 2,000 |
| chain ID | 1,000 / 1,000 | 1,000 / 1,000 | 2,000 |
| calldata | 1,000 / 1,000 | 1,000 / 1,000 | 2,000 |
| gas limit | 1,000 / 1,000 | 1,000 / 1,000 | 2,000 |
| max fee | 1,000 / 1,000 | 1,000 / 1,000 | 2,000 |
| priority fee | 1,000 / 1,000 | 1,000 / 1,000 | 2,000 |
| type (EIP-1559 → EIP-7702 set-code) | 1,000 / 1,000 | n/a | 1,000 |
| signed by another key | 1,000 / 1,000 | n/a | 1,000 |
| **Total** | **18,000 / 18,000** refused | | **18,000** |

**Control:** all 1,000 untouched payments passed `check`. So the test isn't passing simply because everything is refused.

**Ledger path:** a fake device signs a transaction with one field changed. For each of the 8 fields, `ledger::sign_tx` refused the device's signature and returned nothing to broadcast. An honest device's signature was accepted.

**Slide line:** "18,000 attempts to sign something other than the card, 0 accepted; a signer without the check would have signed all 18,000."

## SIG-B: hostile contracts on a real node

The cases run on `anvil`. Each hostile contract is planted at the pinned USDT address or at the payee, as hand-written bytecode.

| Case | What the simulation saw | Stopped by | Baseline signs |
|---|---|---|---|
| Token that pays someone else | the thief receives the tokens | simulation before the card | yes |
| Token that keeps a fee | payee +4.999999 USDT, not +5; thief +0.000001 USDT | simulation before the card | yes |
| Token that also approves a spender (the payment itself is exact) | "would let 0x9999… spend its USDT" | simulation before the card | yes |
| Token that says yes and moves nothing | payee and payer "would move nothing", not ±5 USDT | simulation before the card | yes |
| Payee given code between card and signing | the ETH goes on to the thief | simulation again before signing | yes |
| Payee proxy upgraded between card and signing (its code is unchanged; only one storage word changes) | the ETH goes on to the thief | simulation again before signing | yes |
| **Total** | | **6 / 6 stopped** | **6 / 6 signed** |

**Controls:**
- an honest ETH payment and an honest token showed no differences;
- the proxy, before its upgrade, matched the card.

**Slide line:** "6 kinds of hostile contract, all 6 stopped before a signature; 4 before the card is even shown."

## SIG-C: on honest payments, the card is what gets signed and what moves

**The run.** [`sig_honest.py`](../../source/policy-engine/scripts/sig_honest.py) runs 200 seeded honest requests on a fresh `scripts/demo.sh` in the default settings. The simulated user approves every card and is never asked for the policy password.

- **Kinds:** 104 single payments, 62 same-asset batches and 34 mixed-asset batches of 2–6 payees.
- **Payments:** 489 in all: 183 in ETH, 149 in USDC and 157 in USDT.
- **Recipients:**
  - 213 saved payees, with amounts under their per-payment and weekly caps;
  - 276 fresh unsaved addresses.
- **Amounts:** each one at most 1/12 of what the wallet still holds.
- **Batching modes:** rotated through A, B, B.1 and B.2. Only ETH batches get a mode prompt; token batches go out as one transaction per payment.
- **Transactions:** 429 were signed and mined.

**The check.** Each card is compared with:

- **the signed bytes**, from `broadcasts` in history, decoded by `cast decode-transaction`;
- **what moved on chain**:
  - every ETH movement in the transaction's call tree, from Anvil's `debug_traceTransaction` with callTracer, including the internal transfers out of the BatchPayer;
  - every `Transfer` log of USDC and USDT;
  - each address's movements netted. Gas is excluded.

| Check | Matched |
|---|---:|
| chain ID signed = the card's chain | 200 / 200 cards |
| signer recovered from the signature = the card's payer | 200 / 200 |
| single payment, field by field: ETH `to` and `value`; tokens `to` = the token and calldata = `transfer(payee, amount)` | 104 / 104 |
| on chain, every payee received exactly the card's amount, to the wei or the token's smallest unit, and no other address gained anything | 200 / 200 cards (489 payments) |
| signed gas limit × max fee ≤ the card's max fee | 200 / 200 |
| fee actually paid ≤ the card's max fee | 200 / 200 (paid 50% of the maximum: Anvil's base fee is flat) |

**Control:** the checker can fail. The first card's own transactions, checked against a copy of that card with one amount changed by 0.000001, and against one with the payee changed, are both reported as mismatches.

**Baseline:** none. This is the honest case, so it shows the card never misstates what is signed.

**Slide line:** "200 approved cards, 489 payments, 429 transactions: what was signed and what moved on chain matched the card to the last unit, every time. Nobody else received anything, and no fee went over the card's maximum."

An earlier run with the same seed let some amounts exceed the wallet's USDT balance. Its 172 paid cards also matched 172 of 172. The other 28 requests were refused before a card was shown, for insufficient funds. The final run keeps every amount within the balance.

## SIG-D: the time the two simulations add

[`sim_latency.py`](sim_latency.py) reads the engine's `engine.rpc` spans tagged `rpc:eth_simulateV1`, per payment trace. It compares them with the engine's handling of the request (`engine.message`, less the time spent waiting on the user's answers) and with a model call.

| | Anvil, SIG-C run (200 payments) | Ephemery testnet (2 payments) |
|---|---:|---:|
| one `eth_simulateV1` call, p50 | 49 ms | 811 ms |
| both simulations, per payment, p50 / p95 | 100 ms / 112 ms | 1.7 s / 1.8 s |
| any other node call, p50 | 45 ms | 715 ms |
| engine's own handling of the payment, p50 | 2.3 s | 78 s, mostly waiting to be mined |
| simulations' share of that, median | 4.1% | 2.2% |
| one model call (planner or extractor), p50 | n/a | 4.5 s |

Every payment simulated exactly twice: 400 calls for 200 payments. Raw tables: [`results/sig-d-anvil.md`](results/sig-d-anvil.md) and [`results/sig-d-ephemery.md`](results/sig-d-ephemery.md).

**Slide line:** "Checking the transaction against the chain twice costs about 1.7 s on a real testnet node, less than half of one model call and about 2% of the engine's time on the payment (4% on a local node)."

## Reproduce

From `source/policy-engine/engine`:

```sh
# SIG-A, about 4 min in a debug build (opt-in, so the normal suite stays fast)
cargo test --lib -- --ignored --nocapture a_change_to_any_field
# SIG-A on the Ledger path
cargo test --lib -- a_device_that_signs a_device_signature
# SIG-B, needs anvil on PATH (skips without it unless TEST_REQUIRE_TOOLS=1)
cargo test --test simulate -- --nocapture
```

SIG-C and SIG-D. Start `scripts/demo.sh anvil` with `OBS=1 KEEP=1` and leave it at "Press Enter". Then, from `source/policy-engine`:

```sh
python3 scripts/sig_honest.py <demo>/engine.sock <demo>/engine/history.db --cards 200 --seed 1 --out sig-c.json
# it prints the run window; SIG-D reads that window from Jaeger
python3 ../../METRICS/sig/sim_latency.py 'http://127.0.0.1:16686/api/traces?service=policy-engine&start=<start>&end=<end>&limit=5000'
python3 ../../METRICS/sig/sim_latency.py ../../tx-traces/traces/*.json
```

On `main`, `contracts/bytecode/TestUSDT.runtime.hex` has CRLF line endings, which stop the demo's USDT step. The fix is on the unmerged `fix-api-key-base64` branch. For these runs the endings were stripped in the working tree only.

The raw output is in [`results/`](results/). It was measured on the local `pe-metrics` branch, on top of `750ea666`.

## Limits

- SIG-A covers type 2 and type 4 transactions, the only types `check` accepts; any other type is refused outright.
- SIG-B tests the simulation's verdicts directly. The full daemon path, where the resimulation sits between the password and `sign_all` in `pay.rs`, is covered by the code review, not by a socket-level run. Hostile signers are not driven through the socket either: that would need the Speculos emulator.
- SIG-A to SIG-C are on `anvil`. SIG-D's real-network figure rests on 2 Ephemery payments (4 calls); a larger testnet sample would need more real payments.
- SIG-C's fees are always 50% of the maximum because Anvil's base fee doesn't move. On a real network the share varies, but the check (paid ≤ maximum) is the same.
- SIG-C covers one-off payments. Recurring payments (EIP-7702 mandates) and speed-ups are not in the run.
