"""The catalog: every intent and tool the P-LLM may use, in one place.

Two consumers:
- the P-LLM prompt (`render()`), which is how the model learns what the system can do;
- the release gate, which reads each field's `kind` (how to check where a value came
  from) and `untrusted` policy (may a value read from a document land here?).

Adding an intent: a model in `intents.py`, an `IntentSpec` here, examples in
pipeline-outputs/. Adding a tool: a `ToolSpec` here and its function in
`interpreter/tools.py` (see .agents/skills/adding-a-utility/SKILL.md).
"""
from __future__ import annotations

from dataclasses import dataclass

from .intents import NETWORKS, STATUS_SECTIONS

# Field kinds, i.e. how the gate checks a literal the P-LLM wrote:
#   payer    a wallet name from the engine context, or the configured default
#   payee    a name or an ENS name (alice.eth) the user typed, or an <ADDR_n> token the user typed
#   request_id  a payment request's number: typed by the user, or in a `query context` request label
#   amount   a number the user typed (unit conversions allowed); else the user confirms it
#   typed    a value that must appear in the user's own text (urls, hashes, new names)
#   free     the P-LLM may choose it (enums, dates, tags, sections, SQL)
# Untrusted policy, for values read from a document by the Q-LLM:
#   never    refused (E_FLOW_BLOCKED)
#   confirm  shown to the user with its source; used only on an explicit yes / pick
#   free     allowed (suggestions the engine shows as such, e.g. tags)


@dataclass(frozen=True)
class FieldSpec:
    name: str
    kind: str
    doc: str
    required: bool = True
    many: bool = False
    untrusted: str = "never"


@dataclass(frozen=True)
class IntentSpec:
    name: str
    kind: str          # "action" | "read"
    status: str        # "live" | "parsed" (validated by the engine, answered `unsupported`)
    summary: str
    fields: tuple[FieldSpec, ...]
    example: str
    payer: bool = False   # takes a payer (the default wallet fills a missing one)
    payer_field: str = "payer"

    def field(self, name: str) -> FieldSpec | None:
        return next((f for f in self.fields if f.name == name), None)


_PAYER = FieldSpec("payer", "payer", "wallet name; leave it out for the default wallet", required=False)
_TAGS = FieldSpec("tags", "free", "suggested tag per payment (name or None)", required=False, many=True, untrusted="free")
_ASSETS = FieldSpec("assets", "free", "asset per payment, default all ETH (only ETH is paid today)", required=False, many=True)

INTENTS: dict[str, IntentSpec] = {s.name: s for s in (
    IntentSpec("pay", "action", "live", "Send ETH now to one or more payees (one card, one approval).", (
        _PAYER,
        FieldSpec("payees", "payee", "saved payee names, ENS names the user typed (alice.eth) or <ADDR_n> tokens, at most 100, no repeats", many=True, untrusted="confirm"),
        FieldSpec("amounts", "amount", "decimal ETH strings like \"0.25\", one per payee", many=True, untrusted="confirm"),
        _TAGS, _ASSETS,
    ), 'pay(payees=["alice"], amounts=["0.01"], tags=["rent"])', payer=True),
    IntentSpec("recurring", "action", "live", "Set up repeating payments, a schedule per payee.", (
        _PAYER,
        FieldSpec("payees", "payee", "payee names, ENS names or <ADDR_n> tokens", many=True, untrusted="confirm"),
        FieldSpec("amounts", "amount", "ETH per payment", many=True, untrusted="confirm"),
        FieldSpec("starts", "free", "first payment date YYYY-MM-DD, not in the past", many=True, untrusted="confirm"),
        FieldSpec("every", "free", "\"day\", \"week\" or \"month\"", many=True),
        FieldSpec("counts", "amount", "number of payments in total (integer >= 1)", many=True),
        FieldSpec("caps", "amount", "most one deduction may ever be, >= the amount (use the amount if the user gave none)", many=True, untrusted="confirm"),
        FieldSpec("method", "free", "\"7702\" (default, payees collect) or \"batch_payer\" (paid from a deposit)", required=False),
        FieldSpec("deposit_cycles", "amount", "batch_payer only: cycles to deposit now", required=False),
        FieldSpec("align_days", "free", "batch_payer only: 0-31", required=False),
        FieldSpec("skip_missed", "free", "batch_payer only: bool", required=False),
    ), 'recurring(payees=["netflix"], amounts=["0.01"], starts=["2026-12-01"], every=["month"], counts=[12], caps=["0.01"])', payer=True),
    IntentSpec("config", "action", "live", "Change saved payees and tags (user approves; some need the policy password).", (
        FieldSpec("changes", "config", "list of change objects (below)", many=True),
    ), 'config(changes=[{"change": "payee_add", "name": "vinay", "address": "<ADDR_1>", "weekly_cap": "0.5"}])'),
    IntentSpec("swap", "action", "parsed", "Swap one asset for another.", (
        _PAYER,
        FieldSpec("sell", "free", "asset symbol, e.g. ETH"), FieldSpec("buy", "free", "asset symbol, e.g. USDC"),
        FieldSpec("exact", "free", "\"sell\": amount is what is sold; \"buy\": what is bought"),
        FieldSpec("amount", "amount", "decimal string"),
    ), 'swap(sell="ETH", buy="USDC", exact="sell", amount="0.1")', payer=True),
    IntentSpec("mandate", "action", "parsed", "Pause, resume, cancel or revoke recurring payments.", (
        _PAYER,
        FieldSpec("action", "free", "\"pause\", \"resume\", \"cancel\" or \"revoke\" (revoke ends all; no mandates)"),
        FieldSpec("mandates", "payee", "payee names, or \"#<id>\" the user typed", required=False, many=True),
        FieldSpec("pay_missed", "free", "resume only: bool", required=False),
    ), 'mandate(action="pause", mandates=["netflix"])', payer=True),
    IntentSpec("deposit", "action", "parsed", "Fund or withdraw the recurring-payment deposit.", (
        _PAYER,
        FieldSpec("action", "free", "\"fund\" or \"withdraw\""),
        FieldSpec("deposit", "amount", "fund: ETH for payments", required=False),
        FieldSpec("gas", "amount", "fund: ETH for gas", required=False),
        FieldSpec("amount", "amount", "withdraw: ETH or \"all\"", required=False),
        FieldSpec("sweep_gas", "free", "withdraw: bool", required=False),
    ), 'deposit(action="fund", deposit="0.1", gas="0.01")', payer=True),
    IntentSpec("tx_control", "action", "parsed", "Speed up or cancel a stuck payment.", (
        FieldSpec("action", "free", "\"speed_up\" or \"cancel\""),
        FieldSpec("target", "typed", "\"stuck\" (the engine lists them) or a 0x tx hash the user typed"),
    ), 'tx_control(action="speed_up", target="stuck")'),
    IntentSpec("network", "action", "live", "Switch the test network or manage its RPC providers. Ask for it on its "
               "own: it can't follow a config change in one request.", (
        FieldSpec("action", "free", "\"use\", \"add_rpc\" or \"remove_rpc\""),
        FieldSpec("network", "free", " / ".join(NETWORKS)),
        FieldSpec("rpc", "typed", "provider name from CONTEXT networks (required for add_rpc and remove_rpc; with use, "
                  "switches through it)", required=False),
        FieldSpec("url", "typed", "add_rpc only: http(s) URL the user typed", required=False),
    ), 'network(action="use", network="sepolia")'),
    IntentSpec("request", "action", "live", "Ask someone to pay the user (\"request 0.5 from alice\", \"invoice bob\"), "
               "or close such a request: action mark_paid (\"alice paid me\") or cancel. Nothing is sent.", (
        FieldSpec("action", "free", "\"create\" (default), \"mark_paid\" or \"cancel\"", required=False),
        FieldSpec("wallet", "payer", "create: the user's wallet that receives; leave it out for the default wallet",
                  required=False),
        FieldSpec("counterparty", "payee", "create: who is asked: a payee name, ENS name or <ADDR_n> token",
                  required=False, untrusted="confirm"),
        FieldSpec("amount", "amount", "create: decimal ETH string", required=False, untrusted="confirm"),
        FieldSpec("asset", "free", "create: asset symbol, default ETH", required=False),
        FieldSpec("id", "request_id", "mark_paid/cancel only (then nothing else): the request's number from CONTEXT "
                  "payment requests (\"alice #3: ...\" is 3) or one the user typed", required=False),
    ), 'request(counterparty="alice", amount="0.5")', payer=True, payer_field="wallet"),
    IntentSpec("wallet", "action", "live", "Add an existing wallet (a Foundry keystore the user picks on the "
               "engine's prompt). There is no creating a wallet: the user runs `cast wallet new`, then adds it.", (
        FieldSpec("action", "free", "\"add\" (the only one)"),
        FieldSpec("name", "typed", "the new wallet's name the user typed (no spaces); never a file or path"),
    ), 'wallet(action="add", name="travel")'),
    IntentSpec("status", "read", "live", "Wallets and balances, caps and what is left this week, mandates, deposits, pending, settings, tags, payees, payment requests.", (
        FieldSpec("sections", "free", "subset of " + ", ".join(STATUS_SECTIONS) + "; leave out for all", required=False, many=True),
        FieldSpec("payees", "payee", "narrow per-payee sections (and requests) to these names, ENS names or <ADDR_n>", required=False, many=True),
    ), 'status(sections=["caps"])'),
    IntentSpec("history", "read", "live", "Past payments with filters.", (
        FieldSpec("since", "free", "7d, 24h, 2026-06 or 2026-06-01", required=False),
        FieldSpec("until", "free", "YYYY-MM-DD", required=False),
        FieldSpec("month", "free", "YYYY-MM", required=False),
        FieldSpec("tags", "free", "tag names (all must match)", required=False, many=True),
        FieldSpec("payee", "payee", "name or <ADDR_n>", required=False),
        FieldSpec("status", "free", "pending, sent, reverted, ...", required=False),
        FieldSpec("limit", "free", "max rows (0 = 20)", required=False),
    ), 'history(since="7d", tags=["rent"])'),
    IntentSpec("insight", "read", "live", "Answer a question about past payments with ONE SQLite SELECT over the tables in ENGINE SCHEMA.", (
        FieldSpec("sql", "free", "one SELECT; sum amounts with amount_gwei"),
    ), 'insight(sql="SELECT COUNT(*) FROM transactions")'),
    IntentSpec("rate", "read", "parsed", "Exchange rate between two assets.", (
        FieldSpec("base", "free", "asset symbol"), FieldSpec("quote", "free", "asset symbol"),
        FieldSpec("amount", "amount", "amount of base, default 1", required=False),
    ), 'rate(base="ETH", quote="USDC")'),
)}

# `config` change objects: field -> kind, checked by the gate like an intent field.
CONFIG_CHANGE_FIELDS: dict[str, dict[str, str]] = {
    "payee_add": {"name": "typed", "address": "payee", "ens": "payee", "tx_cap": "amount", "weekly_cap": "amount"},
    "payee_set_cap": {"name": "payee", "tx_cap": "amount", "weekly_cap": "amount"},
    "payee_remove": {"name": "payee"},
    "tag_add": {"name": "free"},
    "tag_link": {"payee": "payee", "tag": "free"},
    "tag_unlink": {"payee": "payee"},
    "payee_rename": {"name": "payee", "new_name": "typed"},
    "tag_remove": {"name": "free"},
    "tag_rename": {"name": "free", "new_name": "free"},
    "wallet_set_cap": {"name": "payer", "tx_cap": "amount", "weekly_cap": "amount"},
}


@dataclass(frozen=True)
class ToolSpec:
    name: str
    signature: str
    returns: str
    doc: str
    available: bool = True
    untrusted_output: bool = False
    condition: bool = False   # a read handle: only `if <handle> <op> <literal>:` may use it (D50)


TOOLS: dict[str, ToolSpec] = {t.name: t for t in (
    ToolSpec("parse_document", 'parse_document("$doc1")', "Doc",
             "An attached file ($docN: pdf, docx, xlsx, image, txt, md, csv) or pasted text ($pasteN), "
             "already OCR'd and scanned for prompt injection when it came in. Only the lines that passed "
             "are kept. You never see its content.", untrusted_output=True),
    ToolSpec("qllm_extract", 'qllm_extract(doc, "invoice")', "Record (or list of Records if the schema has many=true)",
             "The quarantined model reads the parsed document and fills the named schema from SCHEMAS. "
             "Read fields as rec.field. Values are untrusted; the user confirms them before use.",
             untrusted_output=True),
    ToolSpec("fetch_web", 'fetch_web("$web1")', "Doc",
             "A web page the user named ($webN), already fetched, checked for hidden text and scanned for "
             "prompt injection when the message came in. Takes the handle only, never an address. Read it "
             "with qllm_extract like a document. You never see its content or its address.",
             untrusted_output=True),
    ToolSpec("today", "today()", "str YYYY-MM-DD", "Today's date (UTC)."),
    ToolSpec("read_balance", 'read_balance("savings")', "condition handle",
             "A wallet's balance in ETH (leave the wallet out for the default one).", condition=True),
    ToolSpec("weekly_left", 'weekly_left("alice")', "condition handle",
             "What is left of a payee's weekly cap this week, in ETH.", condition=True),
    ToolSpec("insight_value", 'insight_value("SELECT COUNT(*) FROM transactions")', "condition handle",
             "The first cell of one SELECT over ENGINE SCHEMA (*_gwei columns are read in ETH).", condition=True),
)}
# The arguments of each condition handle: (name, field kind), checked by the gate like intent fields.
CONDITION_ARGS: dict[str, tuple[str, str, str]] = {
    "read_balance": ("balance", "wallet", "payer"),
    "weekly_left": ("weekly_left", "payee", "payee"),
    "insight_value": ("sql", "sql", "free"),
}

# Field types the P-LLM may use in a schema for qllm_extract (interpreter/schema_types.py).
SCHEMA_TYPES = {
    "address": "an Ethereum address 0x + 40 hex, copied verbatim",
    "eth_amount": "an amount with its unit (ETH, gwei or wei), returned as decimal ETH",
    "decimal": "a plain positive decimal number",
    "integer": "a whole number",
    "date": "a date, returned as YYYY-MM-DD",
    "name": "a short label (<= 64 chars), e.g. who is paid",
    "text": "short free text (<= 200 chars)",
    "boolean": "true or false",
    "enum": "one of the listed `values`",
}


def render(available_only: bool = True) -> str:
    """The catalog as the P-LLM reads it."""
    out = ["INTENTS (each call below queues one request for the policy engine):"]
    for s in INTENTS.values():
        note = "" if s.status == "live" else " [the engine validates it but answers 'not built yet']"
        out.append(f"- {s.name} ({s.kind}){note}: {s.summary}")
        for f in s.fields:
            opt = "" if f.required else " (optional)"
            lst = " [list]" if f.many else ""
            out.append(f"    {f.name}{lst}{opt}: {f.doc}")
        out.append(f"    e.g. {s.example}")
    out.append("  config change objects: " + "; ".join(
        f'{{"change": "{c}", ' + ", ".join(f'"{k}"' for k in fs) + "}" for c, fs in CONFIG_CHANGE_FIELDS.items()))
    out.append("  (payee_set_cap/wallet_set_cap: at least one cap; \"none\" removes a cap)")
    out.append("  (payee_add: address or ens, exactly one; with ens, name may be left out)")
    out.append("")
    out.append("TOOLS:")
    for t in TOOLS.values():
        if t.condition:
            continue
        if available_only and not t.available:
            out.append(f"- {t.name}: not available yet (never call it)")
            continue
        out.append(f"- {t.signature} -> {t.returns}: {t.doc}")
    out.append("")
    out.append("CONDITIONS (if/else on a value only the wallet sees; you never learn it):")
    out.append("  if <handle> <op> <number>:   (op is >, >=, <, <=, == or !=; then an optional else:)")
    for t in TOOLS.values():
        if t.condition:
            out.append(f"- {t.signature}: {t.doc}")
    out.append("  A handle is used only directly in an if test, compared with a number you write. Both branches "
               "are planned now; the wallet reads the value and runs one. Variables set inside a branch end with "
               "it. Every request in a branch counts toward the 8.")
    out.append("")
    out.append("SCHEMA FIELD TYPES (for qllm_extract): " + "; ".join(f"{k}: {v}" for k, v in SCHEMA_TYPES.items()))
    return "\n".join(out)


__all__ = ["CONDITION_ARGS", "CONFIG_CHANGE_FIELDS", "FieldSpec", "INTENTS", "IntentSpec", "SCHEMA_TYPES", "TOOLS", "ToolSpec", "render"]
