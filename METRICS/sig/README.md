# Signing metrics: the card matches what gets signed

SIG-A and SIG-B from [`METRICS-PRESENT.md`](../METRICS-PRESENT.md). Both run locally: CPU tests and one local `anvil`. No testnet or hardware Ledger is involved.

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

The raw output is in [`results/`](results/). It was measured on the local `pe-metrics` branch, on top of `750ea666`.

## Limits

- SIG-A covers type 2 and type 4 transactions, the only types `check` accepts; any other type is refused outright.
- SIG-B tests the simulation's verdicts directly. The full daemon path, where the resimulation sits between the password and `sign_all` in `pay.rs`, is covered by the code review, not by a socket-level run. Hostile signers are not driven through the socket either: that would need the Speculos emulator.
- All of this is on `anvil`. `eth_simulateV1` on a real node is part of SIG-D.
