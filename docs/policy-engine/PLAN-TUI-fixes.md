# Plan TUI-fixes: wallet UX overhaul

**Branch:** `TUI-fixes` (from `main`)
**Parent doc set:** `docs/policy-engine/`

Background: [ARCHITECTURE.md](ARCHITECTURE.md) · [DECISIONS.md](DECISIONS.md) · [ISSUES.md](ISSUES.md) · [INADEQUACIES.md](INADEQUACIES.md)

## What we're building

27 UX items from user testing of the `wallet` TUI, in six phases. The approval card keeps exact amounts and full addresses throughout; a model's "blocked" answer can only add friction, never allow anything; no mainnet is added.

| Phase | Items | Status |
|---|---|---|
| 1. Foundations: rounded amounts, short addresses, prompt editor and history, chat scroll, footer, no stale waiting line | 1, 2 (part), 4 (cursor), 15 (placeholder), 18, 21, 25, 26 | Done (D112) |
| 2. Structure: tables for contacts, caps, status and rows; history `limit`; slash commands that skip the model; developer notes behind `/debug` | 9, 14, 15, 16, 24 | Done (D113) |
| 3. Header and dashboard: balance, network badge, activity strip, daily and weekly tiles, charts, screen Back/Forward | 4 (screens), 6, 7, 11, 12, 23 | Done (D114) |
| 4. Popups: dimmed background, `⚠ Cap Override Required` with the payment summary, password checklist and strength floor (Fair) | 3, 8, 19, 20, 22 | Done (D115) |
| 5. Security and contacts: `POLICY BLOCK` entries, repeated-bypass flag, duplicate payee checks, tag picker and chips | 5, 13, 17, 27 | Done (D116) |
| 6. Polish: rounded look, address hover, ASCII and `NO_COLOR` modes | 2 (hover), 10 | Done (D117) |

## Interfaces touched

- Phases 1-3 change only `policy-engine/wallet/`.
- Phase 4 adds `summary: Option<Card>` to `Prompt::Password` (`engine-proto`) and moves `override_caps` after preflight in `daemon/pay.rs`. Phase 5 adds a `duplicate_payee` refusal before the config confirm and a `payee_rename` change. These are shared contracts: the other branch owners are told before merge.
