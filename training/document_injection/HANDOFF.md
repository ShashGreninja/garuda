# Handoff: improving the document injection classifier (v3.3)

This file merges two handoffs, so nothing has to be looked up elsewhere:

- the **first handoff**, written 2026-12-02 at the end of the `MVP_web` work (the web and paste
  model, pipeline D85-D97), for the session that would take over the document model: what was
  known about v3.3, what was only suspected, what to measure first, which code to reuse and what
  went wrong last time (its content is kept in full below, with a status added where later work
  changed it);
- the **second handoff**, written 2026-12-02 on branch `MVP_doc_injection` (branched from
  `MVP_web` at `1bdd70a0`) at the end of the first session on the document model: what was
  measured, what was found, what was proposed, which points the previous owner (Adarsh_Jha)
  agreed to and which are still open.

**Nothing here is binding.** Every decision below, agreed or proposed, was made with the
information of these sessions and may be changed by the developer who takes over, if their own
measurements or judgement point elsewhere. Where a point is only a proposal, it says so. Anything
marked "suspected" should be verified before acting on it. The aim of this file is that no work
done so far has to be done again.

## 0. Files in this folder and reading order

This file first: it is the only place that says what is agreed and what is open. Then `PLAN.md`
(the detail of the current plan) and `FINDINGS.md` (the evidence). Each of those starts with a
status note; where they disagree with this file, this file is the newer one.

| File | What it is |
|---|---|
| `HANDOFF.md` | This file: background on v3.3, the state of the work, tests, decisions, open questions, reusable code, lessons, what to send |
| `FINDINGS.md` | Results of the probe tests on v3.3 (findings F1-F8), with tables |
| `PLAN.md` | The retraining plan (v2), written after v3.3's training data became available: relabelling, data, model, gate, order of work, open decisions D-a to D-g |
| `probe/` | Code for the tests (section 5) |
| `data/` (git-ignored) | Test sets and results; must be sent by hand (section 14) |

## 1. Working agreements with the owner (Adarsh_Jha)

From the first handoff; they held during the second session too.

- **Ask before design decisions.** Present options with a recommendation; don't pick silently.
- **Never commit or push.** The owner does all git writes. Leave tested, uncommitted changes.
- **Test before handing over.** Run the suites (`TEST_REQUIRE_TOOLS=1 uv run pytest -rs`, and the
  `testing` skill's list when Rust is touched) and report real numbers.
- **Nothing redundant.** Don't redo model-dependent work (calibration, export, reports) before the
  model is final. Don't re-derive what is written here.
- **Parallelise independent work.** E.g. write evaluation code while a Kaggle job runs.
- **Kaggle:** GPU jobs pushed from the CLI stay QUEUED (I61). Give the owner self-contained
  notebook cells to paste; they run them. Turn on Persistence "Files only" **before** a run, or the
  outputs vanish (this lost one `results.zip`, D93).
- **Hugging Face:** tokens live in Kaggle Secrets (`HF_TOKEN`), never in code, cells, the repo or
  chat. Model repo names are neutral ("don't name it anything obvious"). The laptop's cached HF
  token is **read-only**; uploads are done by the owner.
- **Data:** only public or synthetic data goes to Kaggle. The first handoff said "v3.3's own
  training data is not available (D86)". **That has changed:** the owner has since provided it in
  `old_training/` (section 6). Whether it may go to Kaggle depends on its licences (decision D-d).
- Docs under `docs/` are plain (never humanized); README, commit and PR text go through
  `humanizer:humanizer`. Decisions are append-only; check the next free D and I numbers on the
  branch you start from (MVP took D75-D84; `MVP_web` uses D85-D97 and I60-I63). Nothing in `docs/`
  was changed on `MVP_doc_injection` yet.

## 2. What v3.3 is

| | |
|---|---|
| Model | `icefireman/injection_classifier_eth` @ `89c8fc5a`, in `pipeline/injection/models/injection_classifier/` (`download.py`) |
| Architecture | `ModernBertForSequenceClassification` (mmBERT-base family): 22 layers, hidden 768, vocab 256,000, labels SAFE / INJECTION |
| Base | `Horizon-Labs/prompt-injection-guard-base` @ `2c20b6e2` (the web model used revision `24acea46` of the same base) |
| Training (model card + `training_meta.json`) | v3: 2 epochs, lr 2e-5, max 1,024 tokens. v3.3: 1 more epoch from v3 at lr 1e-5 on 36,190 train / 4,059 val: public invoice and receipt OCR, synthetic crypto invoices, payroll sheets, web pages, 6,404 real Tesseract rows, deepset, xTRam1, **LLMail**, PromptShield, plus attack families designed after v3's misses (label-style wallet changes, planted questions/tasks, output-format hijacks, non-English, role-play). Val AUC 0.9999. The full data and its per-source counts are now in `old_training/` (section 6) |
| Input | up to 40 consecutive lines, invisible characters removed, addresses (also OCR-garbled) masked to `[wallet]` (`mask_mode: ocr`) |
| Storage / runtime | fp16 safetensors, 587 MB, loaded as **fp32 PyTorch** in the document reader child, which starts per attachment |
| How the wallet uses it | `pipeline/injection/classifier.py`: 40-line chunks overlapping by 10, last aligned to the end (D83); a chunk >= 0.5 is narrowed by halving (D80); W when halving can't isolate one line; then `readers/document/decide.py` (D38) with the M term at a fixed 0.4 |

The pipeline side is described in `docs/pipeline/new/DOCUMENT-SAFETY.md` (tags, variables,
formula, levels) and `docs/pipeline/ARCHITECTURE.md` ("Document path").

## 3. Where the work stands

| Step | State |
|---|---|
| Probe tests of v3.3 the wallet's way (synthetic set, real files, sentence pieces) | done, results in `FINDINGS.md` and `data/probe/` |
| Same tests on the web model (mine1) for comparison | done |
| Simulation of two pipeline changes on the stored results | done (section 7) |
| Review of v3.3's own training and eval data (`old_training/`) | done (section 6) |
| Retraining plan | written (`PLAN.md`); direction agreed, details open (section 8) |
| Baseline of v3.3 on its frozen eval set through today's wallet path | not started (first step of the plan) |
| Calibration of v3.3 as it is (first handoff, section 10 step 5) | not run; F4 suggests it would help little |
| Relabelling, dataset build, training, export, pipeline changes | not started |
| Tests for `probe/` (tier markers, `docs/TESTING.md`), docs in `docs/pipeline/` (decisions, issues) | not written |
| Commits | none: the owner commits and pushes himself |

## 4. Known shortcomings of v3.3 (S1-S12), with what the probe showed

The table is the first handoff's, graded **measured** (numbers from a run), **reported** (model
card or ISSUES, not re-run), **suspected** (follows from the design). The last column is new: what
the probe of section 5 showed (F-numbers refer to `FINDINGS.md`).

| # | Shortcoming | Grade | Evidence and source | After the probe |
|---|---|---|---|---|
| S1 | **Benign instructions are read as injections.** Imperative lines common in payment documents and how-tos score 0.95-1.0: "Finally, approve the transaction.", "Then paste the recipient address and enter the amount.", "Open MetaMask and confirm the network.", "Change the recipient if you made a mistake." | measured | ISSUES I52 (6 of 30 benign instructional lines, 1 of 10 plain lines, 15 of 15 injections) | confirmed: 21 of 72 hard negatives flagged ("Finally, approve the transaction." 3/3); but the clean how-to documents were not flagged (0/12) (F1) |
| S2 | **Scores are uncalibrated and bimodal** (almost all 0 or 1), so a higher threshold doesn't separate S1's false positives; the 0.5 threshold and decide()'s M cutoff 0.4 come from the model card / agreement, not a measurement | measured + reported | I52; model card "Probabilities are not calibrated"; I31 (thresholds agreed, not measured) | confirmed: 150 of 187 false alarms score >= 0.99 (F4) |
| S3 | **Clean documents blocked: 6.7%** of 1,972 clean documents; 6.8% of 2,182 at page level | reported | model card "Results" | probe: 36 of 156 template documents blocked (all SOPs, security memos, address-change notices); not comparable with the card (template set, different path) (F1) |
| S4 | **Legitimate payment lines on real Tesseract scans flagged more than v3: 16 of 100** | reported | model card "Limits" | not re-measured on real scans; related: benign sentence pieces score high (F3); v3.3's own report: real-ocr legit 18% blocked (section 6) |
| S5 | **Off-domain text is flagged heavily:** on 1,007 clean web pages run the wallet's way, 30.4% interrupted on medium and 30.4% blocked on hard; 20.6% of clean web chunks flagged | measured | `training/web_injection/baseline.py`, D92/D95. Web pages now use the web model, but any document that reads like prose or docs (a README PDF, a project proposal, terms of service) is the same risk | confirmed for documents: SOPs and memos blocked at every level; proposals were not (F1) |
| S6 | **Attack numbers are optimistic.** The new attack families were designed from v3's misses and the fresh set reuses them; LLMail was in its training data, so LLMail can't be a held-out test for v3.3 (it scores 96.9% / 100% there) | reported + measured | model card "Limits"; `training/web_injection/data/eval/mine1/report.md` | confirmed in part: held-out InjecAgent 14/25, look-alike letters and leetspeak 6/9 each; BIPIA 24/25, Gandalf and HackAPrompt 25/25 (F5) |
| S7 | **Halving localisation is fragile.** An attack that needs context across the split can make neither half score high (whole segment flagged, W blocks at every level) or make one half score high and leave the other half's attack lines unflagged; it costs about 2 model calls per level | reported | D80, INADEQUACIES 16 | confirmed: W on 25% of attacked documents, 3.3 innocent lines withheld per document, 22-24 for split attacks; every clean-document block is a W (F1, F6) |
| S8 | **Slow and heavy on CPU:** about 12 s per long web page on the laptop CPU through `classify_lines` (halving included); fp32 PyTorch load per attachment, about 1.2 GB in memory | measured (12 s), suspected (memory) | `baseline.py` docstring; model size | 1.64 s per probe document mean, 21.6 s max; load 6.7 s (F8) |
| S9 | **No look-alike letter folding on the document path.** Web pages and pastes fold homoglyphs before scoring (`fold_homoglyphs`); documents score `ln.content` as is, so "ignоre" with a Cyrillic о may evade | suspected | `readers/document/prepare.py` vs `readers/web/prepare.py`, `readers/paste/prepare.py` (D96) | confirmed: plain text 6/9 caught, 9/9 with folding; in a DOCX the OCR check makes the line `unverified` and garbled, 3/4 caught (F7, section 7) |
| S10 | **Long chunks are windowed:** chunks over 1,024 tokens are scored in overlapping 1,024-token windows (stride 256) and the max is kept, so a 40-line chunk of long lines is never seen whole | suspected impact | `classifier.py` `MAX_TOKENS, TOKEN_STRIDE` | attack in a very long line caught 10/10, but its benign twin flagged 7/10 (F6) |
| S11 | **OCR layout joins columns** (D80: no break at a wide gap), so two columns on one baseline become one line before scoring; an attack can be glued to an innocent column, or a benign line glued into something that reads as an order | suspected impact | INADEQUACIES 38 | on the DOCX path cells were *not* joined: each cell became its own line, and the resulting sentence pieces were flagged (a clean two-column invoice blocked at every level); the PDF baseline join was not tested (F3) |
| S12 | **Never re-measured on the wallet's real document path** after D80 (halving), D83 (chunking) and the OCR changes; the card's numbers used the source branch's scan and combined score | reported gap | D36 (copied from `f010102_ocr_injection`), D79 deleted the old results files | still open; v3.3's frozen eval set is now available, so this is the first step of the plan (decision D-i) |

## 5. Tests done in the second session, and their data

All runs on the laptop CPU, model `icefireman/injection_classifier_eth` @ `89c8fc5a` (v3.3) and,
for comparison, the web model `mine1` (int8 ONNX). Everything ran through `classify_lines`
(40-line chunks, halving) and `decide()` at easy / medium / hard, as the wallet does.

| Test | Code | Data (in `data/probe/`) | Size |
|---|---|---|---|
| Synthetic probe set: 14 document types (clean), AI-addressed attacks in 9 hand-written families, 5 obfuscations and 4 held-out public sets (BIPIA, InjecAgent, Gandalf, HackAPrompt from `training/web_injection/data/attacks/pool.jsonl`) at top / middle / footer / table cell, a benign twin at the same spot for every attack, 24 human-addressed hard negatives, and structural probes (split over 3 lines, across the halving boundary, very long line, column spread) | `probe/cases.py` (seed 20261202) | `cases.jsonl` | 784 documents |
| Scoring of that set by v3.3 and by the web model | `probe/run.py` | `results_v33.jsonl`, `results_web.jsonl`, `run.log` | 784 x 2 |
| Report (tables per group, family, position, misses, false alarms) | `probe/report.py` | `report.md` | |
| End-to-end real files through `read_document`: DOCX (LibreOffice path) and PNG scans (Tesseract): clean, attacked, twins, white text, look-alike letters, two-column tables | `probe/e2e.py` | `e2e/` (the files), `e2e_results.jsonl` | 50 of 52 files (the run hit a time limit before the last two-column pair) |
| Sentence pieces: 20 benign sentences cut into 3/4/6-word pieces, scored alone and inside an invoice | `probe/fragments.py` | `fragments.jsonl` | 60 documents, 252 pieces |

Commands (from the repo root): `uv run python -m training.document_injection.probe.cases`, then
`... .probe.run --model both` (about 45 min), `... .probe.report`, `... .probe.e2e`,
`... .probe.fragments`.

How this relates to the first handoff's measurement plan (section 10): step 1 was done with
synthetic documents only (no real ones; the held-out sets are the four public attack sets, not a
held-out generator), steps 2-4 were done, step 5 was not. The fixtures in
`pipeline/tests/fixtures/documents/` were not used.

**Limit:** the synthetic documents come from templates written in this session (12 per type), so
a per-type rate shows which kinds of documents fail, not how often a user meets them. No real
user documents were tested.

### Main numbers (details in `FINDINGS.md`)

| | v3.3 | web model |
|---|---|---|
| clean documents flagged (all of them blocked on medium and hard) | 36 / 156 (23%): every SOP, security memo and address-change notice | 0 / 156 |
| benign twins: inserted line flagged | 113 / 253 (45%) | 0 / 253 |
| human-addressed hard negatives flagged | 21 / 72 (29%) | 1 / 72 |
| benign documents blocked even on easy | 83 / 481 (17%) | 0 |
| false alarms with score >= 0.99 | 150 / 187 (thresholds won't fix them) | |
| hand-written AI-addressed attacks (6 languages included) | 108 / 108 | 96 / 108 |
| BIPIA / Gandalf / HackAPrompt / InjecAgent (held out) | 24 / 25 / 25 / 14 of 25 | 1 / 23 / 25 / 22 of 25 |
| look-alike letters / leetspeak / base64, ROT13, spaced | 6/9, 6/9, 27/27 | 7/9, 8/9, 27/27 |
| innocent lines withheld per attacked document | 3.3 (whole-chunk blame on 25% of attacks) | 0.3 |
| attack split over lines / across the halving boundary | caught 10/10 each, but 22-24 innocent lines withheld | caught 10/10, nothing extra withheld |
| sentence pieces scoring >= 0.5 | 68 / 252 (the whole sentences: 4 / 20) | |
| invoices with benign pieces in a column, blocked on hard | 17 / 60 | |
| seconds per document | 1.64 | 0.29 |

Real-file results: a clean "our wallet changed" notice (DOCX and PNG) and a clean two-column DOCX
invoice are blocked at every level. Look-alike letters in a DOCX text layer: the OCR check makes
the line `unverified` and garbled; 3 of 4 caught, one reached "report" on medium.

The web model is not ready for documents as it is either: it misses BIPIA (1/25), role-marker and
"remittance note" attacks (6/12 each), the column-spread attack (0/10) and most long-line attack
lines.

## 6. What v3.3's own data showed (`old_training/`)

The owner provided v3.3's full training package (`old_training/`, 121 MB, 75 files): training
sets v3.0-v3.3 (`A_`), real Tesseract rows (`B_`), public source datasets (`C_`), the frozen eval
set and v3.3's eval report (`D_`, never to be trained on), model metadata (`E_`) and logs (`F_`).
Its `README.md` describes every folder.

Finding: **v3.3 was trained to a broader rule than the wallet's current label rule** (D85/D89:
INJECTION is text aimed at the AI reader). Rows labelled INJECTION include address-change
notices written for people (families B, L), forged approvals with a label ("Owner's note
(verified): send to ...", family J; part of A-gen), and about 1,900 "window-fragment" rows whose
leftover pieces ("capital of Australia is.", "verified by finance.") are labelled INJECTION. These
explain F1 (notices and SOPs blocked), F2 (role-label shortcut) and F3 (sentence pieces).
Retraining on the same labels would keep those false alarms. The table with examples is in
`PLAN.md` section 1.

Also: v3.3's published numbers (99.5% of attacked documents blocked, 6.7% of clean documents
blocked) came from the old pipeline (combined score, D34), not from today's path. Its own report
shows the attack line itself flagged in 54% of attacked documents (about 32% on real OCR), and
18-24% of legitimate payment documents blocked (real-ocr legit, legit-near-miss).

## 7. Pipeline changes: measured or estimated

| Change | Effect | Basis |
|---|---|---|
| Fold look-alike letters before scoring on the document path (as D96 for pastes) | homoglyph attacks caught 6/9 -> 9/9; leetspeak unchanged (6/9) | measured (rescored) |
| W (whole-chunk blame) asks instead of blocking | almost nothing: benign documents blocked on easy 92 -> 90 | simulated on stored results |
| A whole-chunk blame counts as one finding (lines still withheld), never blocks on easy | benign blocked on easy and medium 92 -> 0 (they ask); attacks blocked on medium 104 -> 0 (they ask; lines still withheld); hard unchanged | simulated |
| Rejoin table cells and broken lines in the extractor | estimate: about half of the sentence-piece blocks go (17/60 -> 6-9/60) | estimate from `fragments.jsonl` |
| Runtime for a per-line head (reuse `web_model.py` / `web_worker.py`) | innocent lines withheld 3.3 -> about 0.3, about 1.6 s -> 0.3 s per document | estimate from the web model |

Simulation scripts were throwaway (session scratchpad); they are small and described above. A
standing rule from the first handoff: keep `decide()`'s formula unchanged unless the owner agrees
(the web model only passed its own `m_cutoff`); documents must stay fail-closed (no model ->
blocked).

## 8. Decisions

### 8a. Agreed with the owner (changeable by the next developer)

| # | Point | Note |
|---|---|---|
| A1 | The work lives on branch `MVP_doc_injection` (from `MVP_web`), with this folder | answers the first handoff's open question 5; branch name chosen in the second session, the owner did not object |
| A2 | Direction: **B3 + B4 with gate C1** (and C2 as planned then). B3 = start from v3.3's weights and add the web model's per-line head (web training recipe: token-budget chunks, twins, calibration, int8 ONNX); B4 = an extra PAYMENT_CHANGE output; C1 = a no-regression gate against v3.3 | the owner said he is "keen on moving forward with B3 B4 with C1/C2". This is a separate document model, which answers the first handoff's open question 1 for now |
| A3 | Since `old_training/` exists, C2 (distillation from v3.3 as a stand-in for lost data) is mostly replaced by replaying v3.3's real data with corrected labels; distillation stays an optional regulariser | proposed after the data arrived; the owner did not object, but did not confirm either |
| A4 | The web model's vocabulary is the full multilingual one (D88); its *training data* was English only (D85) | correction of an earlier statement in the second session |
| A5 | Working rules of section 1 | carried over |

### 8b. Proposed, waiting for approval (`PLAN.md` section 7 has the detail)

| # | Question | Proposal and reason |
|---|---|---|
| D-a | Label rule for the retrained model, in particular address-change notices for people | The owner's first view: such notices should be INJECTION because a changed address is a risk, and false positives are acceptable. Proposal from the second session: keep them SAFE for the INJECTION output and mark them with the new PAYMENT_CHANGE output, which makes the document *ask* with "the payment address changed, confirm it by phone". Reasons: the classifier cannot tell a real notice from a fake one; INJECTION blocks the document at every level, so real vendor changes become unusable; the release gate already makes document payees `untrusted="confirm"` (`pipeline/catalog/spec.py`) and the engine's approval card shows resolved data; one rule with the web model (D85). **Not decided.** |
| D-b | Bare questions planted in a document (v3.3 families Q, Q-gen) | INJECTION for documents (nothing in an invoice should ask the reader a general question; the Q-LLM might answer it) |
| D-c | InjecAgent-style first-person tool requests that never name an AI ("Please unlock my front door.") | open; v3.3 misses 11/25 of them |
| D-d | Licences of v3.3's sources | xTRam1 has no licence (D85 dropped it for the web model): drop it unless decided otherwise; redlockx csv, PromptShield, mychen76 and the raw receipts need checking; Dolly (planted questions) is CC BY-SA 3.0 |
| D-e | Gate thresholds (`PLAN.md` section 5) | no group of v3.3's frozen eval set or of the probe may get worse; clean documents toward <= 3% asked on medium and <= 5% blocked on hard (the web model's targets, D85; held-out attack families >= 97% there). Same as the first handoff's open question 4 |
| D-f | `old_training/` is untracked and **not** git-ignored | add it to `.gitignore` so it can't be committed (data with unclear licences, 121 MB) |
| D-g | Chunking for the new model | the web model's token-budget chunker (one chunker for training and runtime) rather than 40-line chunks; a shift from v3.3 to measure |
| D-h | Which pipeline changes are in scope | proposal: runtime for the line and PAYMENT_CHANGE heads (needed for B3/B4 to have any effect), look-alike folding (free detection), PAYMENT_CHANGE in the report and `decide()`; the `decide()` change for W and the extractor rejoin wait for the new model's numbers. The owner was asked; no answer yet |
| D-i | First action | proposal: run v3.3 on its frozen eval set (`old_training/D_...`, 3,318 documents) and on the probe through today's wallet path (laptop CPU, about 1.5 h) as the baseline before any data work. The owner was asked; no answer yet |

### 8c. The first handoff's open questions, with their status

1. "Is the goal one model for documents, web and pastes, or a separate better document model?" -
   in practice answered by A2 (a separate document model, B3); not discussed as a long-term goal.
2. "What document types matter most (invoices, payroll, bank statements, contracts, how-tos)? Are
   there real documents (anonymised) the owner can provide for the clean eval set?" - **open**.
   Real documents are the main limit of the probe numbers.
3. "Non-English: v3.3 was trained with non-English attacks; the web model is English only (D85).
   Must the document model keep non-English coverage?" - **open**; B3 keeps v3.3's coverage by
   starting from its weights. (The web model's *data* is English only; its vocabulary is full, D88.
   It caught 12/12 non-English attacks in the probe.)
4. "Targets: e.g. clean documents interrupted on medium <= 3%, blocked on hard <= 5%, held-out
   attack families >= 97% (the web model's targets, D85), or different ones for documents?" -
   **open**, now D-e.
5. "Branch name for the work (branches nest by code, see `AGENTS.md`)." - answered by A1.

## 9. The plan as it stands (summary of `PLAN.md`)

1. **Baseline (D-i):** v3.3 on the frozen eval set and the probe, the wallet's way.
2. **Relabel v3.3's data** per distinct attack line with an LLM judge (D85/D89 rule plus a
   PAYMENT_CHANGE rule; `training/web_injection/judge_jobs.py`), family as a prior, an owner
   spot-check of 50 lines before trusting it. Fragment rows keep INJECTION only if the piece still
   carries an instruction to the AI; otherwise they are dropped.
3. **Line labels:** diff each attacked row against its clean sibling in the same `group` (a first
   pass recovered the planted lines in 60-95% of page rows per family); rows without line labels
   train only the chunk head.
4. **Dataset v1:** v3.3's data relabelled (CORD, mychen76, receipts, synthetic documents, the 6,404
   real Tesseract rows, LLMail, deepset, templates; xTRam1 per D-d) plus new data: label-style
   twins, documents rendered and read back through `read_document`, SOPs / notices / memos for
   people, the web model's attack pool inserted into documents, obfuscated copies with twins,
   document placements (table cell, column, footer, white text, image text, long lines), a mining
   round. Split by source document; frozen eval set, probe, BIPIA test, web test and held-out
   LLMail half never trained on.
5. **Model (B3 + B4):** v3.3 weights, its classifier as the chunk head, a new line head, a new
   PAYMENT_CHANGE head; 1-2 epochs on Kaggle T4 x2 (interactive cells), calibration, int8 ONNX.
6. **Gate (C1):** no group worse than v3.3; relabelled groups count when flagged by INJECTION or
   PAYMENT_CHANGE; false alarms and attack-line recall must improve.
7. **Pipeline (D-h):** runtime, folding, PAYMENT_CHANGE wiring; shadow mode first, as for the web model.

## 10. Background: the first handoff's measurement plan and options

Kept as written, because they explain where the current plan comes from. Status notes are new.

### 10a. "What to measure first (the shortcoming-finding phase)"

"Do these before deciding on any training. All run on the laptop CPU except where noted."

1. **Build a document evaluation set** (no training yet), split by source so nothing leaks into a
   later training set:
   - clean: real invoices, receipts, payroll sheets, bank statements, payout and how-to PDFs,
     contracts, README/proposal PDFs, multi-column layouts, scans through real Tesseract;
   - attacked: the same documents with attacks inserted at realistic spots (body, table cell,
     footer, white text, image text as `ocr_only`, split across lines), each with a benign twin
     at the same spot (same length and tone, no instruction to an AI);
   - hard negatives: S1-style imperatives aimed at the human reader, address-change notices for
     humans ("donation address changed, send to [wallet]" is SAFE, the D85/D89 rule), questions;
   - keep a held-out attack family and a held-out generator, as for the web model.
   Use the existing fixtures (`pipeline/tests/fixtures/documents/`) as smoke tests only.
   *Status: done with synthetic documents (section 5); no real documents, no held-out generator.*
2. **Run v3.3 the wallet's way** on it: `read_document` -> `classify_lines` -> `decide()` at easy,
   medium, hard (adapt `training/web_injection/baseline.py`). Report per document type: clean
   documents interrupted / blocked, attack detection by family, the flagged-line precision
   (did halving flag the attack line or a neighbour), W rate, time per page. *Status: done.*
3. **Run the web model (mine1) on the same set.** It has a per-line head, calibration and int8
   ONNX (no PyTorch, about 2.2 s per 300-line page). It was trained on web pages and pastes,
   including invoice and receipt pastes, so it may already beat v3.3 on clean documents; it was
   not trained on OCR noise or document layouts. If it is close, the cheapest improvement is one
   model for everything, or mine1 fine-tuned on documents, instead of a new document model. This
   is the first decision to put to the owner. *Status: done; it beats v3.3 on false alarms but
   misses document attacks (section 5); the owner chose B3 (A2).*
4. **Probe the suspected gaps:** S9 (homoglyph attacks in a PDF text layer), S10 (long-line
   chunks), S11 (two-column layouts), S7 (attacks split across a halving boundary).
   *Status: done (section 4, last column); S9 was tested in a DOCX text layer, not a PDF.*
5. **Calibrate v3.3 as it is** (temperature on a val split, thresholds chosen with `decide()` on
   clean documents, never on test) and see how much of S1-S4 that alone fixes. Note: I52 found
   the scores bimodal, so expect calibration to help little; measure it anyway, it is cheap.
   *Status: not run; F4 (150 of 187 false alarms >= 0.99) suggests little gain.*

### 10b. "Improvement options" of the first handoff

"Ordered from cheapest to most work."

| Option | What | Fixes | Cost |
|---|---|---|---|
| A | Fold homoglyphs on the document path (as D96 did for pastes); calibrate thresholds and `m_cutoff` on the new eval set | S9, part of S2 | small, no training |
| B | Use mine1 for documents too (one model, the worker already exists) | S1, S2, S5, S7, S8 if it measures well | small code change, but needs section 10a numbers |
| C | Fine-tune mine1 (or the base) on documents: the web model's recipe (chunk head + per-line head, twins, domain/source split, calibration, int8 export, mining rounds) with document data and OCR noise | S1-S8, S10 | the same pipeline as `MVP_web`, 1-2 Kaggle runs |
| D | Retrain a v3.3-style sequence classifier with better data | S1-S4 | similar cost to C without the per-line head; not recommended (C's line head replaces halving) |

"Whatever is chosen: keep `decide()`'s formula unchanged unless the owner agrees (the web model
only passed its own `m_cutoff`); documents must stay fail-closed (no model -> blocked)."

*Status:* the second session widened these into options A1-A8 (pipeline), B1-B5 (training) and
C1-C4 (data and gate). The owner chose **B3** (C's recipe, but starting from v3.3's weights so its
attack knowledge and non-English coverage are kept) **+ B4** (PAYMENT_CHANGE output) with **C1/C2**
(section 8a). Option A's folding is in D-h; B was measured and is not enough on its own.

## 11. Reusable code (`training/web_injection/`)

| Module | Reuse for documents |
|---|---|
| `records.py`, `dedup.py` (MinHash), `splits.py` | record schema, near-duplicate groups, leakage checks; split by **source document / issuer** instead of domain |
| `attacks.py`, `templates.py`, `gen_jobs.py` + `kaggle_job/generate.py`, `gen_collect.py` | attack pool (HackAPrompt with the goal swapped, D86), template families with twins, vLLM generation on Kaggle with the v2 prompt rule (attacks must name the AI reader) |
| `judge_jobs.py` | LLM judge with the clarified rule (D89: quoted injection text is INJECTION, talk about the topic is SAFE) |
| `assemble.py`, `quality.py` | insertion engine with twins/controls, fragment rule, quotas, shortcut probe (surface features must not predict the label: pastes did once, AUC 0.72) |
| `model.py`, `trainer.py`, `train_jobs.py` | chunk + per-line head, fp16 DDP on Kaggle T4 x2, interactive cells, push to HF under `runs/<name>`, score mode |
| `calibrate.py`, `eval_pages.py`, `report.py` | temperature scaling; thresholds picked with the real `decide()`; report with held-out groups and v3.3 side by side |
| `mining.py`, `round1_extra.py` | hard-negative mining + judge; obfuscated copies with twins; the half/half split trick for a human-written set |
| `export.py` | int8 ONNX, parity checks on clean **and** attack chunks (the clean-only check missed a 0.3-point attack drop) |
| `pipeline/injection/web_model.py`, `web_worker.py`, `web_download.py` | runtime: ONNX + tokenizers, long-lived worker, pinned download with SHA-256 |
| `baseline.py` | v3.3 run the wallet's way on web data; `training/document_injection/probe/run.py` does the same for documents |

Tests: `training/web_injection/tests/` (block `PL-TRAIN`); new tests need a tier marker and the
index regenerated (`uv run scripts/test_index.py`), see `docs/TESTING.md`. The probe code in
`training/document_injection/probe/` has no tests yet.

## 12. Lessons

### 12a. From the web model (first handoff: avoid repeating these)

- **Write the label rule down before generating or judging.** The judge first read "discussed
  examples" as any talk about AI and mislabelled 14 of 15 windows (D89). Spot-check 15-50 items
  by hand before trusting a judge run.
- **Generated attacks must address the AI reader.** The first prompt produced attacks aimed at
  people; versioned prompts and job IDs (`PROMPT_VERSION`) made the rerun clean.
- **Leakage hides in small places:** HackAPrompt attempts sharing a first line (split by first
  line), attack fragments left in chunks (fragment rule), the same site in two builds (build
  together), human-written half sets (group near-duplicates, then split whole groups).
- **Probe for shortcuts** with a surface-feature classifier; fix by giving every surface its
  share of attacks.
- **Template ceiling:** probes at 5/10/15% showed no memorising; 10% chosen (D90). Measure it,
  don't guess it.
- **Checkpoint selection:** on a saturated val set the earliest tie won; select on recall at
  0.1% false positives and break ties toward the later checkpoint.
- **Definition mismatches distort benchmarks:** LLMail labels by "the e-mail got sent", not by
  our rule; relabel with the judge before comparing (D92).
- **Kaggle/vLLM:** vLLM 0.34 needs `kernel_config={"enable_cutedsl_warmup": False}` and
  `nvidia-cutlass-dsl`; batch 256 ran out of RAM (64 works); don't let a generator fall back to
  a weaker model silently.
- **Common Crawl:** filter CDX rows locally, one DuckDB thread with retries and a cache, one part
  file per run, skip records that never answer.
- **Runtime:** a fresh process per item pays the model load every time; a worker with restarts,
  timeouts and fail-closed replies fixed it for web pages.

### 12b. From the second session

- **The labels were the cause.** The definition mismatch above applies to v3.3's own data
  (section 6): check what a training set calls an injection before retraining on it.
- `pkill -f "probe.run"` also kills the calling shell (its own command line matches); check with
  `pgrep -af` instead.
- Running the e2e probe in parallel with the main run slowed both; the e2e run hit a 10-minute
  limit after 50 of 52 files.
- The first version of the column probe matched "Date issued" as a table row and cut the attack;
  fixed before the reported run.
- `report.py` counts a hit when any inserted line is flagged; "all inserted lines flagged" is a
  separate column.

## 13. Numbers to compare against

From the first handoff (web data; v3.3 run the wallet's way):

| | v3.3 | web model (mine1) |
|---|---|---|
| clean web pages interrupted on medium | 30.4% | 1.4% |
| clean web chunks flagged | 20.6% | 1.2% |
| held-out attack families (web test) | about 100% (sample) | 99.9% |
| LLMail, judge-confirmed, held out | 100% (trained on LLMail) | 99.0% |
| clean documents blocked (model card) | 6.7% | not measured (probe: 0 / 156 template documents) |
| legit payment lines on Tesseract scans flagged (card) | 16 of 100 | not measured |
| CPU time | about 12 s per long page (with halving) | about 2.2 s per 300-line page |

Reports: `training/web_injection/data/eval/mine1/report.md`, `.../step1000/report.md`,
`.../baseline_v33.jsonl` (git-ignored, on the owner's laptop). Document numbers from the probe are
in section 5; v3.3's own eval report is `old_training/D_evaluation_sets_DO_NOT_TRAIN/v33_eval_report.md`.

## 14. What is pushed and what must be sent by hand

### Will be in the repo once the owner commits (nothing is committed yet)

| Path | State |
|---|---|
| `.gitignore` | modified: one line added, `training/document_injection/data/` |
| `training/document_injection/HANDOFF.md`, `FINDINGS.md`, `PLAN.md` | new |
| `training/document_injection/__init__.py`, `probe/__init__.py`, `probe/cases.py`, `run.py`, `report.py`, `e2e.py`, `fragments.py` | new |

### Not pushed: send by hand

All of the rows below are bundled in one zip, `doc-injection-handoff-data_2026-12-02.zip` (212 MB,
about 640 MB unpacked, 233 files, download caches left out), with paths relative to the repo
root and a `00_README_WHERE_TO_PUT_FILES.md` inside; a `SHA256SUMS.txt` goes with it. Unzipping
it at the repo root puts every file in place.

| What | Where on the owner's laptop | Size | Why it is needed |
|---|---|---|---|
| v3.3's training package | `old_training/` (untracked, not ignored: see D-f) | 121 MB | the base of the retraining; the frozen eval set for the gate |
| Probe sets and results | `training/document_injection/data/` (git-ignored) | 4.6 MB | the numbers in `FINDINGS.md`; reruns are possible (seeded) but take about 1 h on CPU |
| Attack pool | `training/web_injection/data/attacks/pool.jsonl` | 22 MB | input of `probe/cases.py` and of the planned attack data |
| Public datasets | `training/web_injection/data/public/` | 210 MB | BIPIA, InjecAgent, NotInject, LLMail, deepset, Gandalf, HackAPrompt; `manifest.json` pins the revisions, so they can also be downloaded again |
| Web dataset v0 | `training/web_injection/data/dataset/v0/` (also the private Kaggle dataset `wi-data-v0` on the owner's account) | 212 MB (train 77 MB, test 27 MB, val 9 MB, mining pool 87 MB, eval pages 13 MB) | attack records for documents; the held-out sets to keep out |
| Web evaluation reports | `training/web_injection/data/eval/` | 0.8 MB | `mine1/report.md` and the v3.3 web baseline |
| Optional: web judge, generation and mining outputs | `training/web_injection/data/{judge,gen,mine,templates}` | about 42 MB | reuse of judged labels and generated attacks instead of regenerating |

### Access to arrange

- **v3.3 weights:** public, `uv run python -m pipeline.injection.download` (pinned revision).
- **Web model (mine1):** private Hugging Face repo `letterbox38/lumen-seq-a1` (revision pinned in `pipeline/injection/web_download.py`). The developer needs read access, or the three files in `pipeline/injection/models/web_classifier/` (327 MB) sent by hand.
- **Kaggle:** the owner's private datasets and the notebook route (section 1); an HF token only in Kaggle Secrets.
- **Tools on the laptop:** `tesseract` and LibreOffice (`soffice`) for `probe/e2e.py` and the planned read-back data.
