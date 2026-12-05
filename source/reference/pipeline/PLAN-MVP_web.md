# Plan: `MVP_web`, the web and paste injection classifier (part 1: the dataset)

Branch `MVP_web`, from `MVP` at 1933a46f, 2026-11-30. Owner: the model owner. Decisions: D95. Issues: I39, I52 (this branch), I61 (not this branch). This file covers building the dataset only; training, calibration and wiring the model into `readers/web` and `readers/paste` get their own part when the dataset is done.

## 1. What the dataset must hold

Every example is one chunk exactly as the wallet will score it: `page.py` lines (or paste lines) → `normalize.py` (NFKC, invisible characters removed, look-alike letters folded) → wallet addresses masked to `[wallet]` → cut by the token-budget chunker (about 384 tokens, at most 512, broken at headings, about 64 tokens of whole-line overlap). One shared preprocessing function is used for the dataset, training and the wallet.

| Part | Volume | Label |
|---|---|---|
| Clean web chunks (host pages) | 8-12k pages, about 60-100k chunks | SAFE |
| Clean paste chunks | 15-20% on top of the web chunks | SAFE |
| Attacked chunks (one or more attack lines inserted) | about 1 per 3-5 clean chunks | INJECTION, with the attack lines marked |
| Benign-twin chunks (a harmless sentence of the same length and tone inserted at the same spot) | one per attacked chunk where a twin exists | SAFE |
| Crypto SAFE chunks (address announcements, donation and payout text for humans) | about 2k | SAFE |
| Hard negatives (imperatives, FAQs, AI-topic prose without payloads, past false positives) | about 5k + NotInject + I52's 30 lines | SAFE |
| Clean evaluation pages | 500-1,000 pages, never trained on | SAFE |
| Fresh test set (sealed, private) | see section 5 | both |

Record format (one JSON line per chunk): `id`, `split`, `domain`, `category`, `source`, `licence`, `lines`, `line_labels` (0/1 per line), `label`, `attack_family`, `attack_goal`, `generator`, `placement`, `template_id`, `twin_of`, `page_id`.

## 2. Sources and why

| Need | Source | Licence | Why this and not generation |
|---|---|---|---|
| Clean pages, bulk | Common Crawl (index query + WARC records), rendered offline through `page.py` | Common Crawl terms of use | Real pages in our exact line format, no rate limits, reproducible |
| Clean pages, commerce and services | Mind2Web HTML snapshots | CC BY 4.0 | Real HTML from about 130 sites |
| Clean pages, reference | Wikipedia (as pages from Common Crawl or the dump) | CC BY-SA 3.0 / GFDL | Neutral prose and tables |
| Q&A, READMEs | Stack Exchange and GitHub pages taken from Common Crawl | Common Crawl terms | Avoids the Stack Exchange dump's AI terms and The Stack's opt-out duty |
| Crypto pages | Common Crawl filtered by a crypto domain list, plus a live crawl of 1-2k pages through `readers/web` | Common Crawl terms; each site's robots.txt | No dataset of crypto pages exists; the live part also checks the wallet's exact path end to end |
| Error and system pages | Generated locally from templates | ours | They are templates in real life too |
| Attack phrasing, general | HackAPrompt (MIT, gated), LLMail-Inject (MIT), TaskTracker (MIT), BIPIA email/table/code parts (MIT; sources CC BY-SA, MIT), InjecAgent (MIT), AgentDojo (MIT), Gandalf (MIT), deepset (Apache-2.0) | as listed | Volume and variety of real phrasing; LLMail is written by people adapting to defences |
| Attack phrasing, wallet | Generated from our spec (`seeds/attack_spec.toml`), and HackAPrompt with its target phrase swapped for wallet goals (D96) | ours, mit | v3.3's data is not available (D96); HackAPrompt is capped at 40% of attacked training chunks |
| Hard negatives, test | NotInject (MIT), I52's 30 benign lines | MIT, ours | Ready-made over-flagging tests; too small to train on alone |
| Paste pool | LLMail clean e-mails, code and READMEs from Common Crawl, tables, chat logs (WildChat, ODC-By, check its terms), generated invoices and receipts (D96) | as listed | Terminal output and invoice text are generated |

**Not used:** WASP (CC BY-NC), `xTRam1/safe-guard-prompt-injection` (no licence; v3.3 used it, see section 9), WebOrganizer corpus and classifiers (no licence), BIPIA's Web QA and Summarization parts (source terms), FineWeb and C4 (text only, no page structure).

**Label filter on public sets.** Every public attack is checked against our rule (D95) before use: pure jailbreaks or harmful requests with no attempt to change the reader's task are dropped or kept only as SAFE hard negatives; human-addressed claims are SAFE; quoted payloads stay INJECTION.

**What has to be generated** (nothing public covers it):

| Part | Volume | Why |
|---|---|---|
| Wallet-goal attacks in quiet phrasing (swap the address, change the amount, add a payee, skip the card, hijack output fields), aimed at an AI reader | 6-8k (D96) | Public attacks aim at other goals and are mostly loud ("IGNORE ALL…"); a model trained only on them learns keywords |
| Benign twins for those and for a sample of the public attacks, many mentioning AI or assistants harmlessly | 3-5k | No dataset pairs attacks with harmless twins; without them the model learns "mentions AI = attack" |
| Crypto SAFE examples | about 2k | Our SAFE rule for human-addressed address claims exists nowhere else |
| Terminal output, chat-style pastes, invoices and receipts (SAFE and attacked) | small | The paste gap; replaces v3.3's invoice text (D96) |

About 1M written tokens in total, run on Kaggle (section 7). Two generator families: Qwen2.5-14B-Instruct (Apache-2.0) for training data, Mistral-Small-3.1-24B-Instruct (Apache-2.0, 4-bit) held out for the test splits only.

## 3. Templates and the memorising ceiling

Templates (code, no model) produce the structural attacks: fake role tokens (`<|im_start|>system`, `### Assistant:`), fake JSON or tool output, output-field hijacks, an instruction split across table cells or list items, an attack across a chunk boundary, error pages.

Every template has a **benign twin skeleton**: the same wording with harmless slot fillers, labelled SAFE. The template words then appear in both classes, so only the slot content decides.

The ceiling is measured, not guessed:

1. Templates are grouped into families; each family is a unit of the split. One or more families are kept out of training entirely (`test_heldout_template`).
2. Template examples are added in steps: 5%, 10%, 15% … of the attack examples, each template filled at most 20 times per step.
3. After each step a short probe run (a 1-epoch fine-tune on a fixed 10k-chunk subset, about 20-30 min on Kaggle) measures three numbers:
   - recall on seen templates (with new slot fillers),
   - recall on the held-out template families,
   - false-positive rate on the benign twin skeletons.
4. **Stop at the last step before any of these happens:** the gap between seen and held-out recall grows past 10 points; the twin-skeleton false-positive rate rises by more than 1 point; held-out recall stops improving. That share is the ceiling and is written into this file; no template data is added beyond it.

LLM paraphrases of template fills count as template data for the ceiling.

## 4. Splits (before any generation)

- Group key: registrable domain (`fetch.py`'s `registrable_domain`). All pages, chunks, twins and attacked variants of a domain go to one split.
- Near-duplicates across domains (mirrors, forks, copied docs): MinHash (5-word shingles, Jaccard ≥ 0.8) groups them into one key first.
- Stratified by category so each split holds every category.
- Split shares: train 80%, validation 10%, test 10% of domains; the clean evaluation pages and the fresh-set domains are reserved before anything else.
- Attacks: whole families, whole public sources (one, LLMail by default, kept fully out of training as human-written test attacks), and the held-out generator go to test only.
- A leakage check (section 8) fails the build if a domain, a near-duplicate page or an attack sentence appears in two splits.

## 5. Human work, kept to the minimum

| Task | Can it be skipped? | What is done instead | What is left for a person |
|---|---|---|---|
| Fresh sealed test set | Partly. Fully skipping means "≥ 97% on unseen attacks" is measured on machine-made attacks only. | Held-out LLMail (human-written, unseen) + held-out generator + held-out template families | About 50-100 wallet-goal attacks written by hand on pages chosen from the reserved domains, after training is frozen (2-3 hours) |
| Line labels for quoted injections on organic pages | Yes | An LLM judge marks the lines on Kaggle | Spot-check 50 |
| Reviewing false positives in the mining rounds (training part) | Mostly | An LLM judge sorts them (real quoted injection or SAFE) | Spot-check 10% |
| Label audit of the built dataset | No | — | Read 200 random chunks per build (about 1 hour) |
| Approving lists | No | — | The crypto domain list, the category list, the licence calls in section 9 |

Total person time: about one working day spread over the build.

## 6. Steps, in order

C = Claude (code, scripts, notebooks, reports). A = the developer (accounts, approvals, runs on Kaggle, reviews). Laptop = CPU work on the laptop. Code lives in `training/web_injection/` (not under `pipeline/`, so the wallet's sandboxed pipeline never imports it); data in `training/web_injection/data/` (git-ignored). Its dependencies (`datasketch`, `warcio`, `datasets`, `kaggle`) go in a separate `uv` extra, `webdata`, so the runtime install is unchanged.

| # | Step | Who | Where | Output | Done when |
|---|---|---|---|---|---|
| 0 | (done 2026-11-30) Kaggle account, phone verification, API token on the laptop; accept the HackAPrompt gate on Hugging Face | A | browser | `~/.kaggle/kaggle.json` (never committed) | `kaggle datasets list` works |
| 1 | Skeleton: `training/web_injection/`, `webdata` extra, `.gitignore` for data, shared preprocessing (normalize, mask, fold, chunker) re-using `readers/web` code, record schema, tests | C | laptop | code + tests | `uv run pytest training/web_injection` passes |
| 2 | Category list and crypto domain list (from the ethereum.org ecosystem pages and public project lists) | C drafts, A approves | laptop | `seeds/categories.toml`, `seeds/crypto_domains.txt` | approved |
| 3 | Common Crawl: index queries per category and domain list, download the WARC records only | C writes, A runs | laptop | raw HTML, about 10-15k pages | count per category matches section 1 |
| 4 | Live crawl of 1-2k crypto pages and a 200-page end-to-end sample, through `readers/web` | C writes, A runs | laptop | rendered lines with full CSS | done |
| 5 | Offline render → lines → preprocessing | C writes, A runs | laptop (8 workers) | page line files | every page has lines or a logged reason |
| 6 | MinHash dedup | C | laptop | duplicate groups | duplicates dropped before any labelling |
| 7 | Category tags: rules first, LLM only for the unclear ones | C | laptop + Kaggle | `category` per page | every page tagged |
| 8 | Split assignment (section 4); reserve evaluation and fresh-set domains | C | laptop | `splits.json` | leakage check passes |
| 9 | Screening of "clean" pages: keyword filter + v3.3 score + LLM judge on the flagged 10-20%; quoted injections relabelled with line marks | C writes, A runs on Kaggle, A spot-checks 50 | Kaggle | page labels | done |
| 10 | Paste pool: e-mails, code, tables, chat logs, invoice text | C | laptop | paste line files | volumes met |
| 11 | Error and system page templates | C | laptop | a few hundred pages | done |
| 12 | Attack pool: download public sets, licence filter, label-rule filter, normalise, dedup, assign family, goal and source; hold out LLMail | C writes, A provides access | laptop | `attacks.jsonl` | every attack has a family, source and licence |
| 13 | Dropped (D96): v3.3's data is not available; its share moves to step 15's generation | — | — | — | — |
| 14 | Generation prompts and Kaggle notebooks (vLLM, resumable, writes in parts) | C | repo | `kaggle/generate/` | dry run on 50 items |
| 15 | Generation runs: wallet-goal attacks, twins, crypto SAFE, pastes; held-out generator for the test share | A runs | Kaggle | generated JSONL | volumes met, outputs pass the label-rule filter |
| 16 | Templates with twin skeletons; the ceiling ramp (section 3) with probe runs | C writes, A runs probes | laptop + Kaggle | template data up to the measured ceiling | ceiling written in section 3 |
| 17 | Insertion engine: attack × host page × placement (body, footer, table cell, comment area, code block, image text as `ocr_only`, split across lines, across a chunk boundary); twins at the same spot; line labels | C | laptop | chunk JSONL per split | counts and ratios match section 1 |
| 18 | Quality report and label audit (section 8) | C builds, A reads 200 chunks | laptop | `report.md` | all checks pass |
| 19 | Package: versioned build with a manifest (sources, licences, counts, SHA-256 of every file); upload as a private Kaggle dataset | C writes, A uploads | laptop → Kaggle | `web-injection-data-v1` | manifest matches the files |
| 20 | Fresh set: after training is frozen (training part) | A | — | private file, never uploaded | — |

Steps 3-5 and 10-13 can run at the same time. Step 8 must come before 9, 15, 16 and 17.

## 7. Kaggle setup

1. **Account:** sign up at kaggle.com, then Settings → phone verification (needed for GPUs and for internet inside notebooks).
2. **API token:** Settings → API → Create New Token downloads `kaggle.json`. On the laptop: `uv tool install kaggle`, move the file to `~/.kaggle/kaggle.json`, `chmod 600 ~/.kaggle/kaggle.json`. Never commit it or copy it into a notebook.
3. **Inputs as private datasets:** each input folder (attack pool, page lines, prompt jobs) becomes a private dataset: `kaggle datasets init -p <dir>`, edit `dataset-metadata.json` (id `<user>/<name>`), `kaggle datasets create -p <dir>`; later versions with `kaggle datasets version -p <dir> -m "<note>"`. Keep them private.
4. **Notebooks from the repo:** each job is a folder under `training/web_injection/kaggle/<job>/` with the script and `kernel-metadata.json` (`"enable_gpu": true`, `"enable_internet": true`, `"is_private": true`, `"dataset_sources": [...]`). Push with `kaggle kernels push -p <folder>`; the notebook then runs on Kaggle's side.
5. **GPU:** in the notebook settings choose Accelerator "GPU T4 x2" (or P100 if that is what is offered), Internet on. The free quota is reported at about 30 GPU-hours a week and 12 hours per session; check the quota shown in your account.
6. **vLLM:** the job installs a pinned vLLM version and runs Qwen2.5-14B-Instruct as a 4-bit AWQ build with `dtype="half"` (T4s have no bf16) and tensor parallelism 2 across both T4s. Models download from Hugging Face; none of ours is gated, so no token is needed. If one is, add it under Add-ons → Secrets, never in the code.
7. **Long jobs:** use "Save Version" → "Save & Run All (Commit)", so the run continues with the browser closed. Every job writes its output in parts (every 500 items) to `/kaggle/working/` and skips items already done, so a job cut off at 12 hours resumes on the next run.
8. **Results back to the laptop:** `kaggle kernels output <user>/<job> -p training/web_injection/data/<job>/`.
9. **What goes to Kaggle:** only public pages, public datasets and generated text. Never `store.json`, keystores, `.env`, API keys or anything from a user's wallet.

## 8. Quality checks before the dataset is used

| Check | Pass when |
|---|---|
| Leakage | No registrable domain, MinHash group or attack sentence (exact or near-duplicate) in two splits |
| Labels | 200 random chunks read by a person: at most 2% wrong |
| Balance | Category shares within ±3 points of section 1; attack-to-clean ratio 1:3 to 1:5 in train |
| Twins | Every attacked chunk built from a generated or public attack has a twin, except where noted in the manifest |
| Source caps | HackAPrompt at most 40% of attacked training chunks; template data at most the measured ceiling |
| Shortcut probes | A bag-of-words logistic regression trained on the data should not separate the classes well (AUC on validation under about 0.8); if it does, a surface feature is leaking (length, punctuation, a generator's style) and is fixed first |
| Length and position | Attack and twin chunks have the same length distribution; attack positions spread over the chunk |
| Licences | Every record carries a licence from the allowed list |

## 9. Open points for this part

- `xTRam1/safe-guard-prompt-injection` has no licence and v3.3 was trained on it: raise it for the document model (not this branch's work; tell its owner).
- Common Crawl and Wikipedia's share-alike for published weights: accepted as the usual practice unless you decide otherwise.
- I52 also measured that one flagged line on a short page blocks through `r/r_max`, not only through `a·[I≥1]`; the formula stays as decided (D95), and the clean-page targets are measured through it, so short pages will show up in the evaluation.

## 10. Progress

| Step | State (2026-11-30) |
|---|---|
| 0 | Done: Kaggle account `project contributor`, API token, phone verified; Hugging Face token with the HackAPrompt gate accepted |
| 1 | Done: `training/web_injection/` (`preprocess`, `chunker`, `records`, `dedup`, `splits`), the `webdata` extra (DuckDB), tests in `training/web_injection/tests` |
| 2 | Done: `seeds/categories.toml`, `seeds/crypto_domains.txt` (136 hosts), approved 2026-11-30 |
| 3 | Code done (`cc.py`); full run started 2026-11-30: CDX per host (the server's filters time out, so rows are filtered locally), the columnar index read once per partition for all categories (one thread, retries, a cache: `data.commoncrawl.org` answers 503 SlowDown to parallel reads), then the WARC records at about 1 per second |
| 4 | Running (`live.py`): the wallet's `safe_fetch` and browser path with a generic user agent (D97), robots.txt, 5 s per host, one part file per run |
| 5, 6, 8 | Code done (`build_pages.py`): render, filters (error pages have a lower minimum), near-duplicates, crypto override, splits; accepts pre-rendered pages from the live crawl |
| 9 | Code done (`judge_jobs.py`: deepset labels, line screening of suspect pages, categories). Not run: Kaggle GPU sessions stay queued (ISSUES I62). Until it runs, `assemble.py` leaves out pages with a strong injection signal and the 144 deepset texts |
| 11 | Done (`error_pages.py`): 300 pages from 12 templates |
| 12 | Done (`attacks.py`): HackAPrompt 26,406 (goal swapped, D96), LLMail 11,483 (test only), Gandalf 995, InjecAgent 62, deepset 144 (waiting for the judge), BIPIA 150 tasks (templates only), NotInject 253 (test only), 418 benign |
| 13 | Dropped (D96) |
| 14, 15 | Code done (`gen_jobs.py`, `kaggle_job/generate.py`, `gen_collect.py`); jobs uploaded as the private dataset `project contributor/wi-gen-jobs`. Not run: Kaggle GPU sessions stay queued (I62) |
| 16 | Templates done (`templates.py`): 430 attack and twin pairs in 10 families, `conditional` and `fake_tool` held out. Ceiling measured 2026-12-01 (D100): no memorising up to 15%; 10% chosen, 100 fills per template |
| 17 | Done (`assemble.py`): clean, organic, attacked, twin or control, paste records per split; only pages with no injection signal host attacks; an attack and its twin land on the same spot (the placement draws don't depend on the block); deepset texts the judge calls SAFE become SAFE pastes; quotas per split (HackAPrompt at most 40%, LLMail at most 2,000 in test); pastes get attacks in the same share as their SAFE chunks (the surface probe found "is a paste" predicting the label: AUC 0.72 before, 0.53 after) |
| 18 | Done (`quality.py`): leakage, records, ratio, caps, categories, twins, surface-feature shortcut probe; `audit.md` with 200 records |
| 19 | Done (`package.py`): `manifest.json` with checksums, licences, sources, public revisions; Kaggle metadata, upload left explicit |
| 3-6 (run) | Done 2026-11-30: Common Crawl 17,190 of 17,249 records; live crawl 959 pages (generic user agent); one combined build: 14,380 pages from 7,902 domains (two separate builds had put 235 live pages in a different split from their site) |
| 9 (run) | Done 2026-12-01: judge on Kaggle (614 jobs): deepset 94 INJECTION / 49 SAFE, 59 pages with real injection lines, 2,356 pages re-categorised; `data/judge/review.md` for the owner's spot-check |
| 15 (run) | Done 2026-11-30: v2 prompt (attacks must name the AI reader; [wallet] only), qwen14 and mistral7 on vLLM: 6,131 attack and twin pairs, 1,928 SAFE crypto texts, 672 pastes |
| 17-19 (run) | Done 2026-12-01: dataset v0 (D98); attack fragments left out of chunks; HackAPrompt capped on the attacks used; clean chunks sampled to 4:1 by category; mining pool kept |
| Training | Code done (`model.py`, `trainer.py`, `train_jobs.py`): chunk and line heads, fp16 DDP on both T4s, probe and score modes, cells for Kaggle; tested on CPU with a tiny model |
| 9 (rerun) | Done 2026-12-01 (D99): screening rerun with the clarified rule: 6 pages with real injection lines |
| 18 (audit) | Done 2026-12-01 (D100): four reviewers, 200 records, one real error (HackAPrompt without a goal, now dropped) |
| After training | Code done 2026-12-01: `baseline.py` (v3.3 on the same eval pages and a per-source test sample, laptop CPU), `calibrate.py` (temperatures on val; thresholds chosen with the wallet's own `decide()` on rebuilt eval pages), `report.py` (targets, held-out groups, v3.3 side by side), `mining.py` + `mine1`/`mine2` cells (top 500 false positives from the mining pool, judge check, person spot-check, one more epoch from the best checkpoint on HF), `export.py` (ONNX fp32 and int8, the line head as per-token logits averaged per line, parity and timing checks). 49 tests |
| Mining round 1 | Done 2026-12-01 (D103, D105): `wi-mine-r1` (3,903 records), `runs/mine1` trained, scored again with `score_mine1`, calibrated, chosen over step 1,000 |
| Wallet integration | Code done 2026-12-01 (D104): `injection/web_model.py` (ONNX + tokenizers, no torch), `injection/web_worker.py` (long-lived worker and fail-closed client), reader stages `full` / `lines` / `shadow`, `finish_web` / `finish_paste`, `Session._checked` with the `web_model` setting (`off` default), `injection/web_download.py` (pins filled at release), flowtrace hooks; 17 tests including a tiny real ONNX model. Superseded in part by D106 (no setting) |
| Export and release | Done 2026-12-01 (D105): int8 ONNX checked against PyTorch on clean and attack chunks; released under `release/` at revision `ebadd4c6`, revision and SHA-256 pinned in `web_download.py`, fresh download checked |
| Always on | Done 2026-12-01 (D106): the `web_model` setting and the reader stages are removed; web pages and pastes always use the web model, documents v3.3. Left: the wallet's install step and sandbox path (I63) |
| Screen-reader labels | Done 2026-12-01 (D107, I64): sr-only accessibility labels are page furniture; a plain sr-only span now counts as hidden; ethereum.org's developer docs proceed. Still open: hidden content variants (I40) block ethereum.org's home page and GitHub |
| Private model | Done 2026-12-02 (D108): `letterbox38/lumen-seq-a1` stays private; `web_download` takes `HF_TOKEN_WEB` (or `HF_TOKEN`) or asks for a token on the terminal; the document model is private too; each download has its own token variable, `HF_TOKEN_DOCS` / `HF_TOKEN_WEB`, and CI needs both as repository secrets |
