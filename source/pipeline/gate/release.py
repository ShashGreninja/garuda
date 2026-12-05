"""The release gate: interpreter result -> engine-ready requests. Plain code, no model.

For every value of every queued request, by the field's kind (catalog/spec.py):
- untrusted (read from a document by the Q-LLM): `never` fields refuse it
  (E_FLOW_BLOCKED); `confirm` fields show it with its source and taint reasons and
  need the user's yes; when the document stated several records the user picks one
  first (all fields of a request then come from that record);
- literal (written by the P-LLM): the value must come from the user:
    payer   a wallet the engine lists (or the default wallet)
    payee   a name or an ENS name the user typed, or an <ADDR_n> token the user typed (a raw
            0x address in the program is always refused: the P-LLM never saw one)
    request_id  a number the user typed, or one of the engine's payment request labels
    amount  a number the user typed (unit conversions allowed), else the user confirms it
    typed   appears in what the user typed
    asset   "ETH", or a token symbol the user typed as a word ("usdt"): the model never picks
            the asset a payment is in (D110)
    free    the P-LLM's choice (enums, dates, tags, SQL)
- then tokens become real addresses (vault), the envelope and meta are added, and the
  request is validated one last time with the pipeline-output models.

Several requests: a `directory` change followed by anything else is sent as one
`sequence` (the payee must exist before the payment; a `network` request can't be in
one, so that is refused); otherwise each request is its own `submit`, sharing meta 200
(prompt id) with 201/202 (part, parts). A `settings` request must be the prompt's only
request, in any mode (D65): a plan that queues anything else with it is refused.

Conditions (D50): when the program queued requests inside an `if` on a read handle,
the mode is `plan` and `requests` holds plan items: requests, and
{"if": {"read", <arg>, "op", "value"}, "then": [items], "else": [items]} for the
wallet to evaluate (reference/PIPELINE-STDIO.md, `reply`). Every request in every branch
goes through the same checks; a condition's arguments are checked like the field
they name, and its number like an amount. 201/202 number every request written.

Attachments are document handles ($docN) per top-level request index: the wallet
holds the files and adds them to the `pay` they belong to.
"""
from __future__ import annotations

import re
import uuid
from dataclasses import dataclass, field
from decimal import Decimal, InvalidOperation

from eth_utils import to_checksum_address

from ..catalog import intents as models
from ..catalog.spec import CONDITION_ARGS, DIRECTORY_CHANGE_FIELDS, INTENTS
from ..core.errors import PipelineError
from ..core.security.vault import TOKEN, Vault
from ..core.doc_contract import Reliability, worst
from ..interpreter.values import is_leaf, project
from ..ui import UI

PIPELINE_VERSION = "pipeline 0.2.0 (pllm-interpreter)"
_NUM = re.compile(r"(?<![0-9A-Za-z.])((?:[0-9]+(?:\.[0-9]+)?|\.[0-9]+))\s*(eth|ether|gwei|wei|usdc|usdt|usd|dollars?)?\b",
                  re.IGNORECASE)
# Tokens the engine pays (policy engine D187, D188). A symbol is grounded only if the user typed
# it, as a word or right after a number ("20usdt").
_TOKENS = re.compile(r"(?<![a-z_])(usdc|usdt)(?![a-z0-9_])", re.IGNORECASE)
_DOLLARS = re.compile(r"(?<![a-z_])(usd|dollars?)(?![a-z0-9_])|\$\s*[0-9]", re.IGNORECASE)
UNIT = {"eth": Decimal(1), "ether": Decimal(1), "gwei": Decimal(10) ** -9, "wei": Decimal(10) ** -18,
        # A token or dollar amount is the same number in the token; it never converts to ETH (D110).
        "usdc": Decimal(1), "usdt": Decimal(1), "usd": Decimal(1), "dollar": Decimal(1), "dollars": Decimal(1)}
_LABEL_ID = re.compile(r"#([0-9]{1,12})\b")
_COND_KIND = {read: kind for read, _arg, kind in CONDITION_ARGS.values()}
# What each `settings` action does, for the refusal when it isn't alone (D65).
_SETTINGS_CHANGE = {"change_password": "changing the policy password", "allow_reads": "turning on pipeline reads",
                    "deny_reads": "turning off pipeline reads", "unflag": "clearing the session flag"}


@dataclass
class GateInput:
    result: dict                    # interpreter result (ok: true)
    vault: Vault
    user_texts: list[str]           # masked user messages of this conversation, newest last
    wallets: list[str]
    default_payer: str | None
    requested_at: int
    prompt: str                     # masked text of this message
    script: str
    model: str
    sources: dict[str, str] = field(default_factory=dict)   # $webN -> the address as the user typed it (meta 105)
    request_labels: list[str] = field(default_factory=list)  # `query context` requests ("alice #3: ...")
    # Set for an external agent's plan (D131): one confirmation, headed by this, listing every
    # value of every request, free fields included, with the gate's own lines. A plan of reads
    # only moves nothing and shows its answer only in the wallet, so it isn't asked.
    confirm_all: str | None = None
    confirmed_replay: bool = False  # one payment built and confirmed by the orchestrator, outside the model


@dataclass
class Released:
    requests: list[dict]   # final requests, or if-items (mode "plan")
    mode: str              # "single" | "parts" | "sequence" | "plan"
    attachments: dict[int, list[str]] = field(default_factory=dict)  # top-level index -> ["$doc1", ...]


_INTENT_KIND = {name: spec.kind for name, spec in INTENTS.items()}
_NOT_ETH = {"usdc", "usdt", "usd"}
_UNIT_NAME = {"usdc": "USDC", "usdt": "USDT", "usd": "dollars"}


def _tokens(text: str) -> set[str]:
    return {m.group(1).upper() for m in _TOKENS.finditer(TOKEN.sub(" ", text))}


def typed_units(texts: list[str]) -> dict[Decimal, set[str]]:
    """Each number the user typed -> the units it was typed with: "" (bare), "eth", "gwei", "wei",
    "usdc", "usdt" or "usd" ("20 dollars", "$20"). The number as typed, not converted (D119)."""
    out: dict[Decimal, set[str]] = {}
    for text in texts:
        text = TOKEN.sub(" ", text)
        for m in _NUM.finditer(text):
            try:
                n = Decimal(m.group(1)).normalize()
            except InvalidOperation:
                continue
            unit = (m.group(2) or "").lower()
            unit = {"ether": "eth", "dollar": "usd", "dollars": "usd"}.get(unit, unit)
            if not unit and text[:m.start()].rstrip().endswith("$"):
                unit = "usd"
            out.setdefault(n, set()).add(unit)
    return out


def _ground_assets(plains: list[dict], texts: list[str], current: str) -> None:
    """Assets, checked in code (policy engine D187, D188; pipeline D110-D112, D119):

    - a token in `assets` (or a request's `asset`) must be one the user typed in this conversation;
    - a token the user typed in THIS message must be paid as that token, so "pay alice 10 usdc" with
      `assets` left out can't release 10 ETH. Only this message: a token asked about earlier (a rate
      question) must not stop a later ETH payment (D119);
    - an amount typed only in another unit ("10 usdc" paid in ETH, "500 gwei" as 500 ETH) is refused
      field by field in `_check_literal` (D119, D122);
    - dollars in this message with no token in it name no asset: a plan that pays or requests is refused."""
    typed = {sym for t in texts for sym in _tokens(t)}
    paid: set[str] = set()
    for p in plains:
        if p.get("intent") not in ("pay", "recurring", "request"):
            continue
        for a in p.get("assets") or ([p["asset"]] if p.get("asset") else []):
            sym = a.upper() if isinstance(a, str) else a
            if sym != "ETH":
                if sym not in typed:
                    raise PipelineError("E_UNGROUNDED", what=f"an asset ({sym})")
                paid.add(sym)
    pays = any(p.get("intent") in ("pay", "request") for p in plains)
    now = _tokens(current)
    if (missing := sorted(now - paid)) and pays:
        raise PipelineError("E_PLAN_REJECTED", detail=f"you asked for {', '.join(missing)}, but the plan "
                                                      "pays ETH; nothing was sent")
    if not now and _DOLLARS.search(TOKEN.sub(" ", current)) and pays:
        raise PipelineError("E_PLAN_REJECTED", detail="dollars name no asset; say USDC or USDT (there is "
                                                      "no exchange rate to ETH); nothing was sent")


_TOKEN_UNITS = {"usdc", "usdt", "usd"}
_SMALL_UNITS = {"gwei": Decimal(10) ** -9, "wei": Decimal(10) ** -18}
_UNIT_LABEL = {"usdc": "USDC", "usdt": "USDT", "usd": "dollars", "gwei": "gwei", "wei": "wei", "eth": "ETH"}
# Words that, just before a name, say the user doesn't want it (D122): "not bob", "don't pay bob".
_NEGATION = re.compile(r"\b(?:not|don'?t|do\s+not|never|except|instead\s+of|rather\s+than)\b(?:\s+\S+){0,2}\s*$",
                       re.IGNORECASE)


def amount_grounded(d: Decimal, denom: str, units: dict[Decimal, set[str]]) -> bool:
    """`d` (normalised) as an amount in `denom` ("ETH" or a token symbol) is something the user
    typed in a unit that means it (D122): for ETH a bare number, "eth", or the exact value of a
    "gwei"/"wei" number; for a token a bare number, that token or dollars."""
    seen = units.get(d, set())
    if denom == "ETH":
        if seen & {"", "eth"}:
            return True
        return any((n * _SMALL_UNITS[u]).normalize() == d for n, us in units.items() for u in us if u in _SMALL_UNITS)
    return bool(seen & {"", denom.lower(), "usd"})


def only_negated(name: str, texts: list[str]) -> bool:
    """Every place the user typed `name` follows "not", "don't", "instead of", ... in the same clause."""
    pat = re.compile(rf"(?<![a-z0-9_]){re.escape(name.strip().lower())}(?![a-z0-9_])")
    found = negated = 0
    for text in texts:
        low = text.lower()
        for m in pat.finditer(low):
            found += 1
            clause = re.split(r"[,.;:!?\n]", low[:m.start()])[-1]
            negated += bool(_NEGATION.search(clause))
    return found > 0 and found == negated


def typed_amounts(texts: list[str]) -> set[Decimal]:
    out: set[Decimal] = set()
    for text in texts:
        for m in _NUM.finditer(TOKEN.sub(" ", text)):
            try:
                n = Decimal(m.group(1))
            except InvalidOperation:
                continue
            out.add(n.normalize())
            if m.group(2):
                out.add((n * UNIT[m.group(2).lower()]).normalize())
    return out


def typed_word(value: str, texts: list[str]) -> bool:
    v = value.strip().lower()
    if not v:
        return False
    pat = re.compile(rf"(?<![a-z0-9_]){re.escape(v)}(?![a-z0-9_])")
    return any(pat.search(t.lower()) for t in texts)


def typed_number_ref(n: str, texts: list[str]) -> bool:
    """A record's number the user typed as a reference (D123): "#3", "# 3", "number 3", "no. 3",
    "id 3", "request 3" or "mandate 3"; a bare 3, or the 3 in "0.3", isn't one."""
    if not n.isdigit():
        return False
    num = rf"0*{int(n)}(?![0-9.])"
    pat = re.compile(rf"(?:#\s?|\b(?:number|no\.?|id|request|mandate|payment)\s*#?\s*){num}", re.IGNORECASE)
    return any(pat.search(t) for t in texts)


def typed_whole(value: str, texts: list[str]) -> bool:
    """`value` typed as a whole word (D123): "al" isn't typed by "alice", nor "$web1" by "$web10".
    A value that starts with a letter may follow a digit ("20usdc")."""
    v = value.strip().lower()
    if not v:
        return False
    left = r"(?<![a-z_])" if v[0].isalpha() else r"(?<![a-z0-9_])"
    pat = re.compile(rf"{left}{re.escape(v)}(?![a-z0-9_])")
    return any(pat.search(t.lower()) for t in texts)


def typed_asset(symbol: str, texts: list[str]) -> bool:
    """A token symbol the user typed as a word, or right after a number ("20usdt")."""
    pat = re.compile(rf"(?<![a-z_]){re.escape(symbol.lower())}(?![a-z0-9_])")
    return bool(symbol) and any(pat.search(t.lower()) for t in texts)


def typed_ens(value: str, texts: list[str]) -> bool:
    """An ENS name the user typed whole: `alice.eth` is not grounded by `bob.alice.eth`."""
    v = value.strip().lower()
    pat = re.compile(rf"(?<![a-z0-9_.-]){re.escape(v)}(?![a-z0-9_-]|\.[a-z0-9])")
    return bool(v) and any(pat.search(t.lower()) for t in texts)


def _check_rate_request(requests: list[dict], texts: list[str]) -> None:
    """Catch rate substitutions and dropped explicit amounts before release."""
    rates = [r for r in requests if r.get("intent") == "rate"]
    if not rates or not texts:
        return
    latest = texts[-1]
    symbols = lambda text: set(re.findall(r"\b(?:USDT|USDC)\b", text.upper()))
    named = symbols(latest)
    correction = re.search(r"\b(?:asked for|wanted|meant)\s+(USDT|USDC)\b", latest, re.I)
    if correction:
        named = {correction.group(1).upper()}
    if re.search(r"\bboth\b", latest, re.I) and not named:
        named = next((found for text in reversed(texts[:-1]) if len(found := symbols(text)) >= 2), set())
    used = {str(r.get(k, "")).upper() for r in rates for k in ("base", "quote")}
    if not named <= used:
        raise PipelineError("E_PLAN_REJECTED", detail="the rate request omitted an asset you named; please specify the pair again")
    for rate in rates:
        base = str(rate.get("base", ""))
        match = re.search(rf"\b(\d+(?:\.\d+)?)\s+{re.escape(base)}\b", latest, re.I)
        if match and "amount" not in rate:
            rate["amount"] = match.group(1)
        elif match and Decimal(str(rate["amount"])) != Decimal(match.group(1)):
            raise PipelineError("E_PLAN_REJECTED", detail="the rate request did not preserve your specified amount; please try again")


class Gate:
    def __init__(self, ui: UI):
        self.ui = ui

    def release(self, g: GateInput) -> Released:
        reqs = g.result.get("requests") or []
        if not reqs:
            raise PipelineError("E_PLAN_REJECTED", detail="the program queued no request")
        _settings_alone(reqs)
        docs = g.result.get("docs") or {}
        conds = g.result.get("conds") or {}
        choose = self._picks(g.result.get("groups") or {}, reqs, docs)
        self._choose = choose
        amounts = typed_amounts(g.user_texts)
        self._units = typed_units(g.user_texts)
        confirm_lines: list[str] = []
        plains: list[dict] = []
        for req in reqs:
            intent = req["intent"]
            args = req["args"]
            self._check_fields(intent, args, g, amounts, docs, confirm_lines)
            plain = {"intent": intent, **project(args, choose)}
            plains.append(self._finish(plain, g))
        if not g.confirmed_replay:
            _ground_assets(plains, g.user_texts, g.prompt)
        _check_rate_request(plains, g.user_texts)
        ifs = {cid: self._condition(c, g, amounts, docs, confirm_lines) for cid, c in conds.items()}
        acts = any(_INTENT_KIND.get(p["intent"]) != "read" for p in plains)
        if g.confirm_all is not None and (acts or confirm_lines):
            lines = [line for p in plains for line in plan_lines(p)]
            if confirm_lines:
                lines += ["", "and these were not typed by you:", *confirm_lines]
            if not self.ui.confirm(g.confirm_all, lines):
                raise PipelineError("E_CANCELLED")
        elif confirm_lines:
            ok = self.ui.confirm("Please check these values before they go to the policy engine:", confirm_lines)
            if not ok:
                raise PipelineError("E_CANCELLED")
        if any(r.get("path") for r in reqs):
            mode = "plan"
        else:
            mode = "single" if len(plains) == 1 else (
                "sequence" if any(p["intent"] == "directory" for p in plains[:-1]) else "parts")
        if mode == "sequence" and any(p["intent"] == "network" for p in plains):
            raise PipelineError("E_PLAN_REJECTED", detail="a network change can't run in one sequence with a "
                                                          "directory change; ask for it on its own")
        prompt_id = f"p-{uuid.uuid4().hex[:8]}"
        out = []
        for i, (plain, req) in enumerate(zip(plains, reqs), start=1):
            meta = self._meta(plain["intent"], req, g, docs, self._choose)
            if len(plains) > 1 or mode == "plan":
                meta.update({"200": prompt_id, "201": i, "202": len(plains)})
            plain["requested_at"] = g.requested_at
            plain["meta"] = meta
            try:
                out.append(models.dump(models.parse_output(plain)))
            except ValueError as exc:
                raise PipelineError("E_PAYLOAD_INVALID", detail=str(exc)) from None
        top = _tree(reqs, ifs) if mode == "plan" else list(range(len(out)))
        attachments = {}
        for pos, item in enumerate(top):
            if isinstance(item, int) and out[item]["intent"] == "pay":
                files = [h for h in reqs[item].get("docs") or []
                         if docs.get(h, {}).get("kind", "document") == "document"]   # pages, pastes: no file
                if files:
                    attachments[pos] = files
        return Released(_items(top, out), mode, attachments)

    # ---- conditions ----------------------------------------------------------------------------
    def _condition(self, c: dict, g: GateInput, amounts, docs, confirm) -> dict:
        """One `if` of the plan: its argument checked like the field it names, its number like an amount."""
        read = c.get("read")
        if read not in _COND_KIND or not isinstance(c.get("args"), dict) or len(c["args"]) != 1:
            raise PipelineError("E_PAYLOAD_INVALID", detail="a condition has the wrong shape")
        (arg, wire), = c["args"].items()
        where = f"the condition on line {c.get('line', 0)}"
        self._check_leafs(f"{where} ({arg})", _COND_KIND[read], "never", wire, g, amounts, docs, confirm)
        self._check_leafs(f"{where} (value)", "amount", "never", c.get("value"), g, amounts, docs, confirm)
        value = _unmask(project(wire, {}), g.vault)
        value = value.strip() if read == "sql" else _canon(value)
        num = project(c["value"], {})
        try:
            {"balance": models.check_name, "weekly_left": models.check_payee,
             "sql": lambda v: models.parse_output({"intent": "insight", "requested_at": 0, "sql": v})}[read](value)
            if c.get("op") not in (">", ">=", "<", "<=", "==", "!=") or not re.fullmatch(
                    r"-?[0-9]+(?:\.[0-9]{1,18})?", str(num)):
                raise ValueError("a condition compares with an operator and a decimal")
        except ValueError as exc:
            raise PipelineError("E_PAYLOAD_INVALID", detail=f"{where}: {exc}") from None
        return {"read": read, arg: value, "op": c["op"], "value": str(num)}

    # ---- picks --------------------------------------------------------------------------------
    def _picks(self, groups: dict, reqs: list[dict], docs: dict) -> dict[str, int]:
        used = {g for r in reqs for g in _groups(r["args"])}
        choose: dict[str, int] = {}
        for gid in sorted(used):
            grp = groups.get(gid)
            if not grp:
                raise PipelineError("E_PAYLOAD_INVALID", detail="a choice refers to nothing")
            doc = docs.get(grp.get("doc"), {})
            options = [", ".join(f"{k}: {v}" for k, v in c.items() if v is not None) for c in grp["candidates"]]
            idx = self.ui.choose(f"{doc.get('name', 'The document')} states several records. Which one is meant?"
                                 + _taint_note(doc), options)
            if idx is None:
                raise PipelineError("E_CANCELLED")
            choose[gid] = idx
        return choose

    # ---- per-field checks ---------------------------------------------------------------------
    def _check_fields(self, intent: str, args: dict, g: GateInput, amounts: set[Decimal], docs: dict,
                      confirm: list[str]) -> None:
        spec = INTENTS[intent]
        for name, wire in args.items():
            if intent == "directory" and name == "changes":
                for i, ch in enumerate(wire if isinstance(wire, list) else []):
                    kinds = DIRECTORY_CHANGE_FIELDS.get(project(ch.get("change"), {}) if isinstance(ch, dict) else None, {})
                    for k, v in (ch.items() if isinstance(ch, dict) else []):
                        if k == "change":
                            continue
                        self._check_leafs(f"changes[{i}].{k}", kinds.get(k, "typed"), "never", v, g, amounts, docs, confirm,
                                          denom=_cap_denomination(k))
                continue
            f = spec.field(name)
            self._check_leafs(name, f.kind, f.untrusted, wire, g, amounts, docs, confirm,
                              denom=_denomination(intent, name, args))

    def _check_leafs(self, where, kind, untrusted, wire, g, amounts, docs, confirm, denom=None) -> None:
        """`denom`: the unit an amount field is in ("ETH" or a token symbol), or one per list item;
        None for counts and other unitless numbers."""
        if isinstance(wire, list):
            for i, w in enumerate(wire):
                d = (denom[i] if i < len(denom) else "ETH") if isinstance(denom, list) else denom
                self._check_leafs(f"{where}[{i}]", kind, untrusted, w, g, amounts, docs, confirm, d)
            return
        if isinstance(wire, dict) and "pick" in wire:
            # Every option must be allowed in this field; only the one you picked is shown to confirm.
            for opt in wire["options"]:
                if opt is not None:
                    self._check_leafs(where, kind, untrusted, opt, g, amounts, docs, [], denom)
            chosen = wire["options"][getattr(self, "_choose", {}).get(wire["pick"], 0)]
            if chosen is not None:
                self._check_leafs(where, kind, untrusted, chosen, g, amounts, docs, confirm, denom)
            return
        if not is_leaf(wire):
            raise PipelineError("E_PAYLOAD_INVALID", detail=f"{where}: unexpected value")
        value, prov = wire["v"], wire["p"]
        if prov == "untrusted":
            if untrusted == "never":
                raise PipelineError("E_FLOW_BLOCKED", source="a document", arg=where)
            if untrusted == "confirm":
                reasons = next((d.get("taint_reasons") for d in docs.values() if d.get("name") == wire["s"]), None)
                note = f"  [note: {'; '.join(reasons)}]" if wire.get("t") and reasons else (
                    "  [this document had unverified or suspicious parts]" if wire.get("t") else "")
                where_from = wire["s"]
                if wire.get("l"):
                    where_from += f", line {', '.join(map(str, wire['l']))}"
                if wire.get("r"):
                    where_from += f", {wire['r']}"
                confirm.append(f"{where} = {value}   (read from {where_from}){note}")
            return
        if prov in ("config", "tool") or value is None:
            return
        self._check_literal(where, kind, value, g, amounts, confirm, denom)

    def _check_literal(self, where, kind, value, g: GateInput, amounts, confirm, denom=None) -> None:
        if kind == "free":
            return
        if not isinstance(value, (str, int)) or isinstance(value, bool):
            if kind == "amount" and isinstance(value, float):
                value = repr(value)
            else:
                return
        text = str(value)
        if kind == "payer":
            if g.wallets and text.strip().lower() not in g.wallets:
                raise PipelineError("E_UNGROUNDED", what=f"a wallet ('{text}') the engine doesn't list")
            return
        if kind == "payee":
            if TOKEN.fullmatch(text.strip()):
                if g.vault.get(text.strip()) is None:
                    raise PipelineError("E_UNGROUNDED", what="an address")
                return
            if text.lower().startswith("0x"):
                raise PipelineError("E_UNGROUNDED", what="an address")
            if text.startswith("#"):
                # A mandate's number: "#3" or "mandate 3" typed, not any 3 ("0.3" isn't #3) (D123).
                if typed_number_ref(text[1:], g.user_texts):
                    return
                raise PipelineError("E_UNGROUNDED", what=f"a mandate number ({text})")
            if "." in text:
                if not typed_ens(text, g.user_texts):
                    raise PipelineError("E_UNGROUNDED", what=f"an ENS name ('{text}')")
                if only_negated(text, g.user_texts):
                    confirm.append(f"{where} = {text}   (you wrote it after \"not\" or \"don't\": is {text} meant?)")
                return
            if not typed_word(text, g.user_texts):
                raise PipelineError("E_UNGROUNDED", what=f"a payee name ('{text}')")
            if only_negated(text, g.user_texts):
                # "send 0.5 to alice, not bob" with bob chosen: ask, don't guess (D122).
                confirm.append(f"{where} = {text}   (you wrote it after \"not\" or \"don't\": is {text} meant?)")
            return
        if kind == "amount":
            if text == "all" or text == "none":
                return
            try:
                d = Decimal(text).normalize()
            except InvalidOperation:
                return  # the model check reports the bad shape
            if denom is not None:
                units = getattr(self, "_units", {})
                if amount_grounded(d, denom, units):
                    return
                seen = units.get(d, set()) - {""}
                if seen and denom == "ETH":
                    # A number typed only as gwei, wei, a token or dollars never becomes that many ETH (D119, D122).
                    names = " or ".join(sorted(_UNIT_LABEL[u] for u in seen))
                    raise PipelineError("E_PLAN_REJECTED", detail=f"you wrote {text} in {names}, but the plan has "
                                                                  f"{text} ETH; nothing was sent")
                if seen:
                    names = " or ".join(sorted(_UNIT_LABEL[u] for u in seen))
                    confirm.append(f"{where} = {text} {denom}   (you wrote {text} in {names})")
                    return
            elif d in amounts:
                return
            if denom is not None or d not in amounts:
                confirm.append(f"{where} = {text}   (worked out by the assistant, not typed by you)")
            return
        if kind == "request_id":
            labelled = {m for lb in g.request_labels for m in _LABEL_ID.findall(lb)}
            if not (text.isdigit() and (typed_number_ref(text, g.user_texts) or str(int(text)) in labelled)):
                raise PipelineError("E_UNGROUNDED", what=f"a request number ({text})")
            return
        if kind == "asset":
            symbol = text.strip().upper()
            if symbol != "ETH" and not typed_asset(symbol, g.user_texts):
                raise PipelineError("E_UNGROUNDED", what=f"an asset ({symbol})")
            return
        if kind == "typed":
            if text == "stuck":
                return
            if TOKEN.fullmatch(text.strip()) and g.vault.get(text.strip()) is not None:
                return
            if not typed_whole(text, g.user_texts):
                raise PipelineError("E_UNGROUNDED", what=f"a value for {where}")

    # ---- finishing -----------------------------------------------------------------------------
    def _finish(self, plain: dict, g: GateInput) -> dict:
        intent = plain["intent"]
        spec = INTENTS[intent]
        out = _unmask(plain, g.vault)
        for f in spec.fields:
            if f.kind in ("payee", "payer") and f.name in out:
                out[f.name] = _canon(out[f.name])
        if intent == "network" and isinstance(out.get("url"), str):
            # The URL the user typed became a $webN handle at intake; the model names the handle.
            out["url"] = g.sources.get(out["url"].strip(), out["url"])
        if intent == "directory":
            for ch in out.get("changes", []):
                for k in ("name", "payee", "address", "ens", "tag", "new_name"):
                    if isinstance(ch.get(k), str):
                        ch[k] = _canon(ch[k])
        if intent in ("pay", "recurring"):
            payer = out.get("payer")
            if isinstance(payer, str) and payer in [p for p in out.get("payees", []) if isinstance(p, str)]:
                raise PipelineError("E_SAME_WALLET", name=payer)
            if out.get("tags"):
                out["tags"] = [_canon(t) if isinstance(t, str) else t for t in out["tags"]]
            if out.get("assets"):
                out["assets"] = [a.upper() if isinstance(a, str) else a for a in out["assets"]]
        if intent == "request" and out.get("wallet") is not None and out.get("wallet") == out.get("counterparty"):
            raise PipelineError("E_SAME_WALLET", name=out["wallet"])
        return out

    def _meta(self, intent: str, req: dict, g: GateInput, docs: dict, choose: dict | None = None) -> dict:
        prompt = g.vault.unmask(g.prompt)
        for handle, typed in sorted(g.sources.items(), key=lambda kv: -len(kv[0])):   # $web10 before $web1
            prompt = prompt.replace(handle, typed)
        meta: dict = {"100": PIPELINE_VERSION, "101": g.model[:200], "102": "typed",
                      "105": prompt[:8000], "106": g.script[:8000]}
        if INTENTS[intent].kind == "read":
            meta["700"] = prompt[:8000]
        used = [docs[h] for h in req.get("docs", []) if h in docs]
        if len(used) == 1 and used[0].get("sha256") and used[0].get("kind", "document") == "document":
            meta["404"] = used[0]["sha256"]
        hosts = sorted({d["host"] for d in used if d.get("kind") == "web" and d.get("host")})
        if hosts:
            meta["603"] = ",".join(hosts)          # web source host(s)
        if used:
            # PIPELINE-OUTPUT section 9: 600 injection score R, 604 safety level, 605 risk score S
            scores = [d["injection_score"] for d in used if d.get("injection_score") is not None]
            if scores:
                meta["600"] = max(scores)
            levels = sorted({d.get("level") for d in used if d.get("level")})
            if levels:
                meta["604"] = ",".join(levels)
            meta["605"] = max(float(d.get("risk") or 0.0) for d in used)
            # 405: where each document value came from; 601: the least reliable of those lines
            src = list(_sources(req["args"], choose or {}))
            if src:
                meta["405"] = "; ".join(
                    f"{path}:L{','.join(map(str, lf.get('l') or []))}({lf.get('r') or 'unknown'})"
                    for path, lf in src)[:8000]
                meta["601"] = worst(lf.get("r") or Reliability.UNRELIABLE_UNVERIFIED for _, lf in src).value
        return meta


def _denomination(intent: str, name: str, args: dict):
    """The unit of an amount field (D122): "ETH", a token symbol, a list of them (one per payment),
    or None for counts and other unitless numbers, where any typed number grounds as before."""
    def plain(field):
        try:
            return project(args.get(field), {})
        except (KeyError, TypeError, IndexError):
            return None

    if intent == "pay" and name == "amounts":
        assets = plain("assets")
        return [str(a).upper() if isinstance(a, str) else "ETH" for a in assets] if isinstance(assets, list) else "ETH"
    if intent == "recurring" and name in ("amounts", "caps"):
        return "ETH"
    if intent == "request" and name == "amount":
        asset = plain("asset")
        return str(asset).upper() if isinstance(asset, str) else "ETH"
    if intent == "deposit" and name in ("deposit", "gas", "amount"):
        return "ETH"
    if intent == "rate" and name == "amount":
        base = plain("base")
        return str(base).upper() if isinstance(base, str) and base.strip() else None
    return None


def _cap_denomination(field: str):
    if field in ("tx_cap", "weekly_cap"):
        return "ETH"
    if field.startswith(("usdc_", "usdt_")) and field.endswith("_cap"):
        return field[:4].upper()
    return None


def plan_lines(plain: dict) -> list[str]:
    """One request as the lines an agent's confirmation shows (D131): the intent, then every field
    and value, lists by item; code-written apart from the values themselves."""
    def show(v) -> str:
        if isinstance(v, list):
            return ", ".join(show(x) for x in v)
        if isinstance(v, dict):
            return "{" + ", ".join(f"{k}: {show(x)}" for k, x in v.items()) + "}"
        return "none" if v is None else str(v)

    out = [f"{plain.get('intent', '?')}:"]
    for k, v in plain.items():
        if k in ("intent", "requested_at", "meta") or v is None or v == []:
            continue
        out.append(f"  {k} = {show(v)}")
    return out


def _settings_alone(reqs: list[dict]) -> None:
    """D65: a `settings` request is the prompt's only request (no other submit, sequence step or branch)."""
    if len(reqs) == 1 and not reqs[0].get("path"):
        return
    for req in reqs:
        if req["intent"] == "settings":
            action = project(req["args"].get("action"), {})
            what = _SETTINGS_CHANGE.get(action, "a settings change")
            raise PipelineError("E_PLAN_REJECTED", detail=f"{what} has to be sent on its own, as a message with "
                                                          "nothing else in it")


def _sources(wire, choose: dict, path: str = ""):
    """(path, leaf) for every document value in the request, the picked option for picks."""
    if isinstance(wire, dict) and "pick" in wire:
        opt = wire["options"][choose.get(wire["pick"], 0)]
        if opt is not None:
            yield from _sources(opt, choose, path)
    elif is_leaf(wire):
        if wire["p"] == "untrusted":
            yield path, wire
    elif isinstance(wire, list):
        for i, w in enumerate(wire):
            yield from _sources(w, choose, f"{path}[{i}]")
    elif isinstance(wire, dict):
        for k, v in wire.items():
            yield from _sources(v, choose, f"{path}.{k}" if path else k)


def _tree(reqs: list[dict], ifs: dict[str, dict]) -> list:
    """Request indexes nested under the conditions they sit in (Emitted.path), in program order."""
    root: list = []
    for i, req in enumerate(reqs):
        level = root
        for cid, branch in req.get("path") or []:
            if not (level and isinstance(level[-1], dict) and level[-1]["_id"] == cid):
                level.append({"_id": cid, "if": ifs[cid], "then": [], "else": []})
            level = level[-1][branch]
        level.append(i)
    return root


def _items(tree: list, out: list[dict]) -> list:
    return [out[x] if isinstance(x, int) else {"if": x["if"], "then": _items(x["then"], out),
                                                "else": _items(x["else"], out)} for x in tree]


def _groups(wire):
    if isinstance(wire, dict) and "pick" in wire:
        yield wire["pick"]
    elif isinstance(wire, list):
        for w in wire:
            yield from _groups(w)
    elif isinstance(wire, dict) and not is_leaf(wire):
        for v in wire.values():
            yield from _groups(v)


def _unmask(value, vault: Vault):
    if isinstance(value, str):
        s = value.strip()
        if TOKEN.fullmatch(s) and vault.get(s) is not None:
            return vault.get(s).address
        return TOKEN.sub(lambda m: vault.get(m.group(0)).address if vault.get(m.group(0)) else m.group(0), value)
    if isinstance(value, list):
        return [_unmask(v, vault) for v in value]
    if isinstance(value, dict):
        return {k: _unmask(v, vault) for k, v in value.items()}
    return value


def _canon(v):
    if isinstance(v, list):
        return [_canon(x) for x in v]
    if not isinstance(v, str):
        return v
    s = v.strip()
    if s[:2].lower() == "0x" and len(s) == 42:
        try:
            return to_checksum_address(s)
        except ValueError:
            return s
    return s.lower()


def _taint_note(doc: dict) -> str:
    return " (Parts of this document couldn't be verified.)" if doc.get("tainted") else ""


__all__ = ["Gate", "GateInput", "PIPELINE_VERSION", "Released", "typed_amounts", "typed_ens", "typed_word"]
