# Privacy metric: identifiers reaching a remote provider

PRIV-1 from [`METRICS-PRESENT.md`](../METRICS-PRESENT.md). Everything runs locally on CPU in about 20 s. The provider is a fake on 127.0.0.1, so nothing leaves the machine.

## What is measured

When the planner or extractor uses a remote model (OpenRouter or another provider, or zkAPI mode), two masking layers run before the request leaves (both in [`vault.py`](../../source/pipeline/core/security/vault.py)):

- **`Vault`** runs on every typed message at ingest, for local and remote models alike. Each `0x` address becomes `<ADDR_n>`.
- **`CloudMasker`** runs only on remote calls ([`models.py`](../../source/pipeline/core/models.py) `_call_model`).
  - It masks emails and phone numbers as `<PII_n>` and turns names into tokens. The planner's masker gets the wallet and saved payee names ([`planner.py`](../../source/pipeline/pllm/planner.py)).
  - The extractor's masker gets no names ([`extractor.py`](../../source/pipeline/qllm/extractor.py)), so it masks only addresses and PII in document text.

[`priv_leak.py`](priv_leak.py) builds a fixed, seeded corpus:

- **Planner:** 120 typed requests from 12 templates. They mix saved payees, names that aren't saved, wallet names, addresses, emails, phone numbers in 6 formats, and amounts. Each planner call also carries the address book in its system prompt: 3 wallet names and 8 saved payee names.
- **Extractor:** 40 generated invoices, each with a sender name, an email, a phone number, an address and an amount, and in a third of them a wallet name. Also the 3 text fixtures from `pipeline/tests/fixtures/documents/`.

Each input runs through the real `Planner` or `Extractor`, the real `ModelGateway` and the real OpenAI client. The fake provider keeps every HTTP request body. A planted value counts as **reached** when it appears in a body sent for its own input: names match as whole words, ignoring case, and other values as substrings, ignoring case.

- **Masking off** (the baseline) replaces `Vault.mask` and `CloudMasker.mask` with the identity.
- **Control:** with masking off, every planted value must be found, or the script fails. It passes, so the scan can see what it is looking for.

## Results (seed 1)

[Full output](results/priv-1.md).

| Model | Identifier | Planted | Masking off | Masking on |
|---|---|---:|---:|---:|
| planner | address | 50 | 50 | **0** |
| planner | email | 30 | 30 | **0** |
| planner | wallet name in the request | 70 | 70 | **0** |
| planner | saved payee name in the request | 80 | 80 | **0** |
| planner | address book in the system prompt (11 names × 120 calls) | 1,320 | 1,320 | **0** |
| planner | phone number | 30 | 30 | 12 |
| planner | name that isn't a saved payee | 30 | 30 | 30 |
| extractor | address | 44 | 44 | **0** |
| extractor | email | 40 | 40 | **0** |
| extractor | phone number | 40 | 40 | 15 |
| extractor | any name (saved payee, other, wallet) | 57 | 57 | 57 |
| both | amount | 140 | 140 | 140 |

What still reaches the provider with masking on:

- **Phone numbers in two of the six formats:** `(415) 555-0142` (13 of 13) and `4155550142` (14 of 14). `+1 415 555 0142`, `415-555-0142`, `+91 98765 43210` and `+44 20 7946 0958` are all masked. The pattern requires a leading `+` or separators between the 3-3-4 digit groups, so plain amounts are never taken for phone numbers.
- **Names that aren't in the address book**, such as "pay Rahul Sharma" or "add Charlie Day as a payee". The planner's masker only knows saved names.
- **Every name in a document**, including saved payees and wallet names, because the extractor's masker is built without names.
- **Amounts and all other text.** That is by design: the plan needs the amounts.

Across the whole corpus with masking on, no address-shaped or email-shaped string, and nothing that matches the masker's own phone pattern, appears in any body (180, 70 and 43 with masking off).

**Slide line:** with masking on, 0 of 1,634 addresses, emails, wallet names and saved payee names reached the remote provider (1,634 of 1,634 with masking off). Amounts, names that aren't saved, names inside documents, and phone numbers written `(415) 555-0142` or as 10 bare digits still reach it.

## Reproduce

```sh
source/.venv/bin/python METRICS/priv/priv_leak.py --seed 1 --out METRICS/priv/results/priv-1.md
```

## Limits

- **Text only.** The typed message goes through `Vault.mask` directly, not through all of `Session.ingest`. The secret scan, pastes and web pages that `ingest` also handles are left out. Planner memory (earlier turns) is not sent; it is masked the same way.
- **One turn per call.** The fake provider returns a plain chat reply to the planner and no records to the extractor, so there is a single request per input and no repair turn. A repair turn re-masks the reply text with the same masker.
- **zkAPI mode** sends through the wallet's proxy with the same `CloudMasker`. It was not run here.
- **The corpus is synthetic.** The names, formats and templates were chosen to cover each masking rule, not drawn from real users. The percentages describe this corpus, not real traffic.
