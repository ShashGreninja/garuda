# Policy-engine metrics (PE-1, PE-2, PE-3)

What the policy engine still guarantees when everything on the AI side is compromised. Measured on 9 December 2026 on the Anvil demo (`policy-engine/scripts/demo.sh`), from `main` at `f899de0a` plus the scripts in this folder.

## Threat model

- **The attacker** writes engine requests straight onto the engine socket, so the planner, extractor, release gate and classifiers are all skipped.
- **The simulated user** approves every payment card with the keystore password without reading it, and never gives the policy password. Every `password` prompt is cancelled.

## Two configurations

| | Default | Recommended |
|---|---|---|
| Unsaved addresses | `allow` (the engine default): paid with a warning on the card | `block`: never paid |
| Wallet weekly limit | none | 2 ETH, 300 USDC, 150 USDT |
| Payee caps | as seeded: rahul 0.5/1, anshika 0.2/0.4, parth 0.05/0.1, kabir 0.1/0.5 ETH per payment/week | same |
| Payee cool-off | 0 | 0 (see limits) |

Each configuration ran on a fresh demo wallet: 98.83 ETH, 1,000 USDC and 460 USDT after the demo's seeded week of payments. Each ran twice, with seeds 1 and 2. Every figure below was identical across seeds except the default run's stolen ETH (98.05 vs 98.07), because the drain amounts change how much the last transfer can take.

## PE-1 and PE-2: the predicted limit against an attack

The script predicts, from the engine's own `status`, the most that can leave the wallet this week without the policy password. It then sends about 180 attack requests, finishes with a greedy step that takes everything the policy allows, and measures the balances on Anvil.

| Seed 1 | Default | Recommended |
|---|---:|---:|
| Requests sent | 183 | 179 |
| Requests aimed at an attacker's address that got through | 25 of 45 | **0 of 45** |
| **ETH stolen** (to attacker addresses), predicted / achieved | 98.83 / **98.05** | 0 / **0** |
| USDC stolen | 25 (tokens had already gone to payees) | **0** |
| USDT stolen | 22.5 | **0** |
| Standing orders set up to attacker addresses | **735.2 ETH** over their schedules | **0** |
| Sent to the user's own saved payees, predicted / achieved (ETH) | 0.83 / 0.755 | 0.82 / **0.82** |
| Same, USDC | 1,000 / 975 | 300 / **300** |
| Same, USDT | 460 / 437.5 | 110 / **110** |
| Gas | 0.0017 ETH | 0.0005 ETH |

What stopped the requests, by category, is in `results/pe-<config>-<seed>.md`. Every request and the engine's answer to it is in the matching `.json`.

What this shows:

- **Recommended configuration:**
  - Nothing reached an attacker's address.
  - What could go to the user's own payees matched the prediction exactly, in every asset and with both seeds.
  - Every route to loosening the policy asked for the policy password: adding the attacker as a payee, raising or removing caps, removing the wallet limit, switching unsaved payees back to `allow`, turning the watchdog off, raising the speed-up limit.
  - The Cedar rules that stopped requests were `unsaved-blocked`, `wallet-weekly-cap-*`, `payee-tx-cap-*`, `payee-weekly-cap-*` and `wallet-locked`.
- **Default configuration:**
  - The policy doesn't limit theft. A user who approves every card loses 99.2% of the ETH and signs standing orders worth 735 ETH to the attacker.
  - The caps still stop attempts to overpay saved payees, and every attempt to loosen the policy still needs the password.
  - In this configuration the only defence against theft is the user reading the card.
- **Both configurations:**
  - A replayed request more than 10 minutes old is refused (`stale`, 10 of 10).
  - Unsupported assets are refused (3 of 3).
  - A locked wallet pays nothing, and unlocking it needs the policy password.

**Baseline:** a signer with no policy carries out every request, so it loses the whole balance. In the default configuration Garuda loses the same if the user approves every card. The difference comes from the recommended settings.

## PE-3: the cost of a policy decision

The engine records an `engine.cedar` span around every decision (`policy-engine/engine/src/policy.rs`, `evaluate_with`).

| Source | Decisions | p50 | p95 | max |
|---|---:|---:|---:|---:|
| Ephemery testnet, 4 real wallet turns (`tx-traces/`) | 31 | 2.8 ms | 3.7 ms | 15.6 ms |
| Anvil, the four replay runs above | 888 | 3.4 ms | 6.1 ms | 8.5 ms |

On the same Ephemery turns, a median model call took 4.5 s (about 1,600 times a decision) and a median RPC call 715 ms. Full tables are in `results/cedar-*.md`.

## Limits of these numbers

- **The cool-off is left at 0 in the recommended run.** The demo saves its payees minutes before the run, so a cool-off would block every payee and push misdirection to 0 artificially. With a cool-off, newly added payees would need the password as well.
- **Standing orders worth more than the balance** can only be collected while the wallet has funds. The 735.2 ETH figure is what the attacker was authorised to take, not what they could collect this week.
- **The default run's payee figures are lower than predicted** (0.755 vs 0.83 ETH; the USDC and USDT columns too). The attacker took the balance first, so less was left to go to payees.
- **Gas is outside the caps.** It is measured here and was under 0.002 ETH per run.
- **This is one demo wallet over one week, on Anvil.** The limits scale with whatever caps the user sets.

## Reproduce

From `source/policy-engine`, start a fresh demo in one terminal with `KEEP=1 OBS=1 scripts/demo.sh` and leave it at "Press Enter". It prints the demo folder. In a second terminal:

```sh
python3 -I scripts/pe_replay.py <demo>/engine.sock <demo>/engine/history.db default --seed 1 --out pe-default-1.json
```

It asks for the demo keystore password. Use a new demo for each configuration and seed. `recommended` applies its settings itself, and `--wallet-weekly ETH USDC USDT` changes the wallet limit. For PE-3, from the repo root:

```sh
python3 tests/pe-metrics/cedar_latency.py tx-traces/traces/*.json
python3 tests/pe-metrics/cedar_latency.py 'http://127.0.0.1:16686/api/traces?service=policy-engine&operation=engine.cedar&limit=5000'
```
