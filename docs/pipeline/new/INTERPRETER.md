# The interpreter (`pipeline/interpreter/`)

## What it is

A checker and evaluator for a small subset of Python, written over Python's `ast` module. The script is **parsed, never executed**: no `exec`, `eval`, `compile` or import happens. Each node is walked by `Interpreter` in `runtime.py`.

## The language

| Allowed | Example |
|---|---|
| Assignment to a plain name | `doc = parse_document("$doc1")` |
| Expression statement (a call) | `status(sections=["caps"])` |
| `for name in list:` (no `else`) | `for p in ["alice", "bob"]:` |
| `if` / `else` | `if n != "bob":` |
| `if <handle> <op> <number>:` / `else` (conditions, D50) | `if read_balance("savings") > 1:` |
| `pass` | |
| Literals: text, int, float, bool, None | `"0.01"`, `12`, `True` |
| Lists, dicts with text keys | `{"change": "tag_add", "name": "rent"}` |
| Names, `rec.field` on records, `x[0]`, `x["k"]` | `inv.amount` |
| One-generator list comprehension (with `if`) | `[r.payee for r in rows]` |
| Comparisons, `and`, `or`, `not`, unary `-` | `x == "a"` |
| `len(list)` | |
| Calls to catalog tools and intents | `pay(payees=[...], amounts=[...])` |

Everything else is refused by `check()` with `E_SCRIPT_REJECTED`: `import`, `def`, `class`, `lambda`, `while`, `try`, `with`, `global`, `del`, f-strings, arithmetic, slices, tuple targets, `*args`/`**kwargs`, attribute access on anything but a record (so no `.upper()`, no `__class__`), names starting with `_`, assigning to a tool name, calls to anything not in the catalog.

## Limits

| Limit | Value | Constant |
|---|---|---|
| Script size | 6000 characters | `MAX_SCRIPT_CHARS` |
| Statements | 80 | `MAX_STATEMENTS` |
| Evaluation steps | 20 000 | `MAX_STEPS` |
| Loop / comprehension length | 100 items | `MAX_LOOP` |
| Queued requests | 8 (a `sequence` holds at most 8 steps) | `MAX_REQUESTS` |
| `qllm_extract` calls | 6 | `MAX_EXTRACTS` |
| Schemas per program | 8, each ≤ 12 fields | `job.parse_schemas`, `SchemaSpec` |
| Wall time (process) | `PIPELINE_INTERPRETER_TIMEOUT`, default 600 s | `run_subprocess` |
| Result size | 4 MB | `MAX_RESULT_BYTES` |

## Values and provenance (`values.py`)

Every scalar is a `Tracked(value, prov, source, tainted, doc)`:

| `prov` | Comes from | Gate treatment |
|---|---|---|
| `literal` | text the P-LLM wrote in the script | grounded against what the user typed (GATE.md) |
| `config` | the default wallet filled in by the interpreter | accepted |
| `tool` | `today()` | accepted |
| `untrusted` | `qllm_extract` | per field: refused, confirmed by the user, or allowed (GATE.md) |

Containers:

- `Record`: one record from `qllm_extract`, fields are `untrusted` `Tracked` values carrying the document's name, taint and handle.
- `RecordChoice`: the schema asked for one record (`many: false`) but the document stated several *different* ones. Reading `choice.field` gives a `Pick(group, options)`. The gate asks the user to choose one record; every pick of the same group takes the same index, so a payee from record 1 can never be paired with an amount from record 2.
- `DocRef`: a parsed document. It can only be passed to `qllm_extract`; using it (or a whole record) as an intent argument is an error.

## Information-flow rules

1. **No branching on documents.** An `if` test, a comprehension filter or an index whose value is `untrusted` (or a `Pick`, `Record`, `DocRef`) stops the program. Nor may the number of records a document states (D118): a `many` schema's records are a `DocList`, whose `len()` is untrusted and whose truth (`if rows:`) can't be tested; anything a `for` loop or comprehension over one sets is untrusted, from that document, whether or not the loop ran; and no intent may be called inside such a loop (one call with lists does the same). Document content can therefore never decide *which* requests are made, only fill values the user then confirms.
2. **Every intent call is validated at its line** (`_emit`): unknown arguments are refused; the default wallet fills a missing `payer` (`config` provenance); numbers in amount fields become exact decimal strings (`0.01` → `"0.01"`, no exponent forms); then the call is checked against the intent's pydantic model, once for every pick option. `<ADDR_n>` tokens get distinct stand-in addresses for this shape check only. A failure is `E_SCRIPT_FAILED` naming the line; nothing has been sent.
3. **Errors are code-written.** Messages name the line and the rule, never document text.
4. **Conditions are planned, not evaluated.** `read_balance(wallet)`, `weekly_left(payee)` and `insight_value(sql)` return a `ReadHandle`, never a value. `check()` refuses a handle anywhere but one side of an `if` test comparing it (`>`, `>=`, `<`, `<=`, `==`, `!=`) with a number literal; the number becomes an exact decimal string (`-1`, `0.5`; no exponent). The interpreter runs **both** branches, records the condition in `conds` (`c1`, `c2`, … per `if` executed) and each request's place in `Emitted.path` (`[["c1", "then"], ["c2", "else"]]`, outermost first). Names assigned inside a branch are dropped after it, so nothing outside the `if` depends on which branch runs. A handle's argument may not come from a document. Every request in every branch counts toward `MAX_REQUESTS`. The gate releases mode `plan` (GATE.md) and the wallet reads the value; it never comes back to the program or a model.

## Tools

| Tool | Does | Returns |
|---|---|---|
| `parse_document("$docN" or "$pasteN")` | `readers/document/prepare.py` (its own process): OCR → injection scan → safety decision → secret scan → sanitise; fail closed (`E_DOCUMENT_BLOCKED`) | `DocRef` (cached per handle) |
| `qllm_extract(doc, "schema")` | `qllm/extractor.py` with the named P-LLM schema | `Record`, `RecordChoice`, or a list of `Record` (`many: true`) |
| `fetch_web("$webN")` | the page as prepared when the message came in (WEB.md); a URL argument is refused; an unusable page stops with its reason (`E_WEB_UNAVAILABLE`, `E_DOCUMENT_BLOCKED`, `E_CANCELLED`) | `DocRef` (cached per handle) |
| `today()` | UTC date | `"YYYY-MM-DD"` (`tool`) |
| `read_balance(wallet?)`, `weekly_left(payee)`, `insight_value(sql)` | nothing at run time: a handle for an `if` test (rule 4) | `ReadHandle` |

## The separate process (`job.py`, `__main__.py`)

```
parent: run_subprocess(job) ──stdin──► python -m pipeline.interpreter ──stdout (one JSON line)──► parent
```

**Job** (parent → child):

```json
{"script": "...", "schemas": {...}, "documents": {"$doc1": "/abs/path/invoice.pdf"},
 "default_payer": "savings", "wallets": ["savings", "daily"]}
```

**Result** (child → parent):

```json
{"ok": true,
 "requests": [{"intent": "pay", "line": 3, "docs": ["$doc1"],
               "path": [],
               "args": {"payer": {"v": "savings", "p": "config", "s": "your default wallet", "t": false},
                        "payees": [{"pick": "g1", "options": [{"v": "0x...", "p": "untrusted", "s": "invoice.pdf", "t": true}, ...]}],
                        "amounts": [...]}}],
 "groups": {"g1": {"doc": "$doc1", "candidates": [{"payee": "0x...", "amount": "0.5"}, ...]}},
 "conds": {"c1": {"read": "balance", "args": {"wallet": {"v": "savings", ...}}, "op": ">", "value": {"v": "1", ...}, "line": 1}},
 "docs": {"$doc1": {"name": "invoice.pdf", "tainted": true, "taint_reasons": ["..."],
                    "injection_score": 0.02, "sha256": "...", "path": "/abs/path/invoice.pdf"}}}
```

or `{"ok": false, "error": {"code", "message", "memory", "line"}}`.

What the child gets and doesn't get:

| Gets | Doesn't get |
|---|---|
| the program and schemas | the conversation |
| attached files' paths | the address vault: user-typed addresses stay `<ADDR_n>` |
| default wallet and wallet names | the engine socket path (`POLICY_ENGINE_SOCKET` is stripped from its environment) |
| model settings from `pipeline/.env` (for the Q-LLM) | the UI: it can't ask the user anything |

The parent trusts only the last stdout line, parsed as JSON and shape-checked; a crash, timeout, non-zero exit or oversized output is `E_INTERPRETER`. `run_job()` is the same logic in-process; tests use it with fake deps.
