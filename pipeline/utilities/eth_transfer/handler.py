"""eth_transfer: checks and prepares one ETH payment for the policy engine.

The planner model only copies fields out of the conversation. Everything here is
plain code:
- grounding: the amount, unit and payee name must appear in what the user typed
  for this task (masked text, so addresses are tokens);
- vague payees ("this person"), ENS names, invalid names -> ask;
- unsaved payees -> confirm (asked of the policy engine per name; the payee list
  is never in a prompt, and a near-miss name is never substituted). The engine
  then asks for the address and offers to save it;
- own wallet as payee -> confirm; same wallet as payer and payee -> stop;
- amounts as words, several amounts, document vs typed amount -> confirm;
- unsupported requests (tokens, fiat, other networks, "all my ETH", schedules,
  several payments) -> a fixed message;
- quoted or forwarded wording ("my landlord texted: ...", "summarise this") ->
  confirm, naming the payee and amount (BUG-030);
- the zero address and the precompiles -> refused (BUG-043).
Payee and payer grounding read `session.task_texts` (every user text of the
task). Amounts, units and the backstops read `session.amount_texts`: the same
minus a message that was refused as unsupported, so its "$5" or "usdc" can't
fire again on the follow-up (BUG-037).
The payload is the `pay` intent of docs/PIPELINE-OUTPUT.md, built from resolved
values only and checked against schemas/engine/request.schema.json.
"""
from __future__ import annotations

import re
import unicodedata
from decimal import Decimal, InvalidOperation, localcontext

from ...core import schemas
from ...core.errors import PipelineError
from ...core.provenance import Prov, Value
from ...core.security.vault import ANY_TOKEN, TOKEN
from ..base import Check, Confirm, Missing, NeedsRead, Ok, Outcome, PreparedAction

FIELDS = ("payer", "payee_kind", "payee", "amount", "amount_words", "unit")
UNIT_WEI = {"wei": Decimal(1), "gwei": Decimal(10) ** 9, "ETH": Decimal(10) ** 18}
UNIT_DECIMALS = {"wei": 0, "gwei": 9, "ETH": 18}
NAME_RE = re.compile(r"^[a-z0-9 _-]{1,32}$")
DOC_RE = re.compile(r"^\$doc[0-9]{1,2}$")
AMOUNT_RE = re.compile(r"^(?:0|[1-9][0-9]*)?(?:\.[0-9]+)?$")
NUMBER_IN_TEXT = re.compile(r"(?<![A-Za-z0-9_.$])(\d+(?:\.\d+)?|\.\d+)(?![\d.])")
UNIT_IN_TEXT = {
    "ETH": re.compile(r"(?<![a-z])(?:eth|ether|ethers)(?![a-z])|Ξ", re.IGNORECASE),
    "gwei": re.compile(r"(?<![a-z])gwei(?![a-z])", re.IGNORECASE),
    "wei": re.compile(r"(?<![a-z])wei(?![a-z])", re.IGNORECASE),
}
VAGUE = {
    "this person", "that person", "the person", "person", "him", "her", "them", "they", "he", "she",
    "someone", "somebody", "anyone", "anybody", "whoever", "my friend", "a friend", "friend", "that guy",
    "this guy", "the guy", "that girl", "this girl", "you", "me", "myself", "this one", "that one",
    "this", "that", "them all", "my buddy", "buddy", "the recipient", "recipient", "the payee", "payee",
}
WORDS = {
    "zero": 0, "one": 1, "two": 2, "three": 3, "four": 4, "five": 5, "six": 6, "seven": 7, "eight": 8,
    "nine": 9, "ten": 10, "eleven": 11, "twelve": 12, "thirteen": 13, "fourteen": 14, "fifteen": 15,
    "sixteen": 16, "seventeen": 17, "eighteen": 18, "nineteen": 19, "twenty": 20, "thirty": 30,
    "forty": 40, "fifty": 50, "sixty": 60, "seventy": 70, "eighty": 80, "ninety": 90, "hundred": 100,
}
# Deterministic backstops for what the planner should mark unsupported (BUG-022, BUG-039).
_DAYS = r"(?:monday|tuesday|wednesday|thursday|friday|saturday|sunday)"
_FIAT_WORDS = (r"usd|us\$|dollars?|bucks?|inr|rs\.?|rupees?|eur|euros?|gbp|pounds?|quid|yen|jpy|chf|francs?|"
               r"cad|aud|nzd|sgd|hkd|cny|rmb|yuan|krw|brl|reais|mxn|pesos?|lira|rub|roubles?|rubles?|"
               r"zar|aed|dirhams?|sek|nok|dkk|kronor|krona|kroner|pln|zloty|grand")
BACKSTOPS = [
    ("network", re.compile(
        r"\b(mainnet|polygon|matic|arbitrum|optimism|bsc|bnb chain|binance smart chain|avalanche|avax|solana|"
        r"bitcoin|zksync|zk sync|linea|starknet|gnosis|fantom|celo|op mainnet|holesky|goerli|"
        r"base (?:mainnet|sepolia|chain|network|l2)|(?:on|via|over) (?:base|scroll|blast|mantle|mode|taiko))\b", re.I)),
    ("token", re.compile(
        r"\b(usdc|usdt|dai|weth|wbtc|steth|wsteth|reth|cbeth|frxeth|usde|tether|erc-?20|erc-?721|"
        r"nfts?|shib|pepe)\b", re.I)),
    ("fiat", re.compile(
        r"[$€£₹¥₩₽₺]\s?\d|\d\s?[$€£₹¥₩₽₺]"
        rf"|\b\d+(?:[.,]\d+)?\s?(?:{_FIAT_WORDS})(?![a-z])"
        rf"|\b(?:{_FIAT_WORDS})\s?\d", re.I)),
    ("relative_amount", re.compile(
        r"\b(all (of )?my|half (of )?my|my (whole|entire) balance|everything (i have|in it|in there|left)|"
        r"the rest of (my|the)|all (of )?the (eth|ether|funds|money)|"
        r"(remaining|whole|entire|full) balance|whatever(?:'s| is)? left|max(imum)? (amount|balance))\b"
        r"|\d+ ?(?:%|percent) of\b", re.I)),
    ("schedule", re.compile(
        rf"\b(every (day|week|month|year|quarter|other|second|\d+|{_DAYS})|daily|weekly|monthly|quarterly|"
        r"yearly|annually|semi-?annually|biweekly|bi-weekly|fortnightly|"
        r"each (day|week|month|quarter|year)|per (day|week|month|quarter|year)|"
        r"(once|twice|\d+ times) (a|per) (day|week|month|year)|"
        rf"tomorrow|tonight|next (week|month|year|{_DAYS})|this (week|month|year)|later (today|on)|"
        r"in (\d+|a|an|one|two|three|a few) (minutes?|hours?|days?|weeks?|months?)|"
        rf"on {_DAYS}|on the \d+(st|nd|rd|th)|recurring|subscription|standing order)\b", re.I)),
]
# Quoted, forwarded or "summarise this" wording (BUG-030): what follows is
# someone else's text, so a payment it names is confirmed by name and amount.
QUOTED = re.compile(
    r"\b(?:texted|emailed|e-mailed|messaged|wrote|writes|says|said|forwarded|fwd|dm'?e?d|whatsapp'?e?d|"
    r"tweeted|posted|replied)\b[^\n]{0,60}?:"
    r"|\b(?:summari[sz]e|summary of|translate|explain|paraphrase|proofread|rewrite|rephrase|reply to|respond to|"
    r"read (?:this|it) (?:out|back))\b"
    r"|[\"“”«»„]"
    r"|(?:^|[\s:(])['‘][^'’\n]*\b(?:send|pay|transfer|remit|wire)\b[^'’\n]*['’]"
    r"|\b(?:fyi|from the (?:group )?chat|forwarded message|this (?:message|text|email|e-mail|sms|dm))\b",
    re.I)
# The zero address and the precompiles (0x01-0x0a, 0x100): funds sent there are lost (BUG-043).
BURN_ADDRESSES = frozenset("0x" + format(n, "040x") for n in (0, *range(1, 0x0B), 0x100))


def _empty_call() -> dict:
    return {k: None for k in FIELDS}


def _eth_string(wei: int) -> str:
    """Exact: integer arithmetic, so no 28-digit Decimal rounding (BUG-038)."""
    whole, frac = divmod(wei, 10**18)
    return f"{whole}.{frac:018d}".rstrip("0").rstrip(".") if frac else str(whole)


def to_wei(amount: str, unit: str) -> int | None:
    """A plain decimal string in `unit` -> exact wei, or None if it has more decimals than the unit allows."""
    whole, _, frac = amount.partition(".")
    frac = frac.rstrip("0")
    digits = UNIT_DECIMALS[unit]
    if len(frac) > digits:
        return None
    return int(whole or "0") * 10**digits + (int(frac.ljust(digits, "0")) if digits else 0)


def _shown(text: str, limit: int = 40) -> str:
    """Model-written text that goes into a question: no control or format characters, no tokens (BUG-032)."""
    text = "".join(c for c in text if not unicodedata.category(c).startswith("C"))
    return ANY_TOKEN.sub("", text)[:limit]


def is_burn_address(address: str) -> bool:
    return address.lower() in BURN_ADDRESSES


def _exact(text: str) -> Decimal:
    with localcontext() as ctx:
        ctx.prec = 100
        return +Decimal(text)


def numbers_in(texts: list[str]) -> set[Decimal]:
    out = set()
    for t in texts:
        for m in NUMBER_IN_TEXT.finditer(ANY_TOKEN.sub(" ", t)):
            try:
                out.add(_exact(m.group(1)))
            except InvalidOperation:
                pass
    return out


def word_numbers_in(texts: list[str]) -> dict[str, Decimal]:
    found = {}
    for t in texts:
        for w in re.findall(r"[a-z]+", t.lower()):
            if w in WORDS:
                found[w] = Decimal(WORDS[w])
    return found


def conflicting_unit_near_value(texts: list[str], value: Decimal, unit: str) -> bool:
    """Could the amount be in a different unit than the one chosen?

    True when another unit word appears anywhere in the task text and the
    number isn't written right before the chosen unit ("1000 eth"). A
    character window around the number missed "1000 (same unit as last time,
    so gwei)" (BUG-017), so the whole text counts."""
    clean = [ANY_TOKEN.sub(" ", t) for t in texts]
    if not any(rx.search(t) for other, rx in UNIT_IN_TEXT.items() if other != unit for t in clean):
        return False
    for t in clean:
        for m in NUMBER_IN_TEXT.finditer(t):
            try:
                if _exact(m.group(1)) != value:
                    continue
            except InvalidOperation:
                continue
            rest = t[m.end():]
            if UNIT_IN_TEXT[unit].match(rest.lstrip(" ")):
                return False
    return True


def _contains_phrase(text: str, phrase: str) -> bool:
    # A trailing '.', '-' or '@' plus more letters means the user typed a longer
    # token (an ENS name, an email, a hyphenated name) -- not the bare phrase.
    return re.search(rf"(?<![a-z0-9_]){re.escape(phrase)}(?![a-z0-9_.@-])", text, re.IGNORECASE) is not None


class EthTransfer:
    def __init__(self, plugin, **_):
        self.plugin = plugin
        self.manifest = plugin.manifest
        self.q = plugin.read_json(self.manifest["questions"])
        self.strict = schemas.load(self.manifest["args_schema"])

    # ---- planner output -> calls ---------------------------------------------------
    def unsupported(self, reason: str) -> PipelineError:
        return PipelineError("E_UNSUPPORTED", reason=reason,
                             detail=self.q["unsupported"].get(reason, self.q["unsupported"]["not_a_payment"]))

    def merge(self, pending: list[dict] | None, out: dict, session) -> list[dict]:
        joined = self._without_wallet_names("\n".join(session.amount_texts), session)
        for reason, rx in BACKSTOPS:
            if rx.search(joined):
                raise self.unsupported(reason)
        if out.get("unsupported"):
            raise self.unsupported(out["unsupported"])
        calls = out.get("calls") or []
        if len(calls) > self.manifest["max_calls_per_turn"]:
            raise self.unsupported("multiple_payments")
        base = dict(pending[0]) if pending else _empty_call()
        call = dict(base)
        if calls:
            new = calls[0]
            if new.get("payee") is not None:
                call["payee"], call["payee_kind"] = new["payee"], new.get("payee_kind")
            if new.get("amount") is not None:
                call["amount"], call["amount_words"] = new["amount"], new.get("amount_words")
            for k in ("payer", "unit"):
                if new.get(k) is not None:
                    call[k] = new[k]
        call = self._normalize(call)
        problems = schemas.errors(self.strict, call)
        if problems:
            raise PipelineError("E_PLAN_REJECTED", detail="; ".join(problems))
        return [call]

    @staticmethod
    def _without_wallet_names(text: str, session) -> str:
        """A wallet called "daily" or "base" is not a schedule or a network: drop
        "from daily", "to daily" and "daily wallet" before the backstops run. A bare
        "daily" still counts as a schedule word."""
        for name in session.directory.wallet_names:
            n = re.escape(name)
            text = re.sub(rf"\b(?:from|to) (?:my |the )?(?:wallet )?{n}\b|\b{n} wallet\b", " ", text, flags=re.I)
        return text

    @staticmethod
    def _normalize(call: dict) -> dict:
        c = dict(call)
        for k in FIELDS:
            if isinstance(c.get(k), str):
                c[k] = c[k].strip() or None
        p = c.get("payee")
        if p:
            if TOKEN.fullmatch(p):
                c["payee_kind"] = "address"
            elif DOC_RE.fullmatch(p):
                c["payee_kind"] = "document"
            elif c.get("payee_kind") not in ("name", "address", "document"):
                c["payee_kind"] = "name"
            if c["payee_kind"] == "name":
                c["payee"] = p.lower()
        else:
            c["payee_kind"] = None
        if c.get("payer"):
            c["payer"] = c["payer"].lower()
        if c.get("unit"):
            c["unit"] = {"eth": "ETH", "gwei": "gwei", "wei": "wei"}.get(c["unit"].lower(), c["unit"])
        return c

    # ---- checks ---------------------------------------------------------------------
    def _resolve_payer(self, call: dict, session) -> tuple[str, Prov] | Missing:
        d, s = session.directory, session.settings
        wallets = d.wallet_names
        listed = ", ".join(wallets) if wallets else "your saved wallets"
        # The planner's payer counts only if the user typed it (BUG-018); otherwise default or ask.
        p = call.get("payer")
        if p and _contains_phrase("\n".join(session.task_texts), p):
            if d.available and p not in d.wallets:
                return Missing(["payer"], self.q["payer_unknown"].format(payer=_shown(p, 32), wallets=listed))
            return p, Prov.USER
        if d.available:
            if s.default_payer and s.default_payer in d.wallets:
                return s.default_payer, Prov.CONFIG
            if len(wallets) == 1:
                return wallets[0], Prov.CONTACT
            if not wallets:
                raise PipelineError("E_CONFIG", detail="the policy engine has no wallets; add one with `policy-engine payer add`")
            return Missing(["payer"], self.q["payer"].format(wallets=listed))
        if s.default_payer:
            return s.default_payer, Prov.CONFIG
        return Missing(["payer"], self.q["payer"].format(wallets=listed))

    def _doc_candidate(self, call: dict, session):
        h = call["payee"]
        idx = session.picks.get(h)
        return None if idx is None else session.candidates[h][idx]

    def validate(self, call: dict, flags: set[str], session) -> Check:
        texts = session.task_texts
        amount_texts = session.amount_texts
        joined = "\n".join(texts)
        kind, payee = call.get("payee_kind"), call.get("payee")
        amount, unit = call.get("amount"), call.get("unit")
        # Only well-formed values are echoed into a question; other planner text never is (BUG-032).
        amount_ok = bool(amount) and amount != "." and AMOUNT_RE.fullmatch(amount) is not None
        amount_text = (f"{amount} {unit}" if unit else amount) if amount_ok else "the payment"
        payee_ok = bool(payee) and (TOKEN.fullmatch(payee) is not None or NAME_RE.fullmatch(payee) is not None)
        to_text = f" to {payee}" if payee_ok and kind != "document" else ""

        # -- payee
        if not payee:
            return Missing(["payee"], self.q["payee"].format(amount_text=amount_text))
        cand = None
        if kind == "name":
            if payee in VAGUE:
                return Missing(["payee"], self.q["payee_vague"].format(payee=_shown(payee)))
            if payee.endswith(".eth"):
                return Missing(["payee"], self.q["payee_ens"].format(payee=_shown(payee)))
            if not NAME_RE.fullmatch(payee):
                return Missing(["payee"], self.q["payee_invalid"].format(payee=_shown(payee)))
            if not _contains_phrase(joined, payee):
                return Missing(["payee"], self.q["payee_ungrounded"].format(amount_text=amount_text))
        elif kind == "address":
            entry = session.vault.get(payee)
            if entry is None:
                raise PipelineError("E_PLAN_REJECTED", detail="the model used an address token that doesn't exist")
            if payee not in joined:
                return Missing(["payee"], self.q["payee_ungrounded"].format(amount_text=amount_text))
            if is_burn_address(entry.address):
                raise PipelineError("E_BURN_ADDRESS")
        elif kind == "document":
            if payee not in session.documents:
                raise PipelineError("E_PLAN_REJECTED", detail="the model used a document handle that doesn't exist")
            cand = self._doc_candidate(call, session)
            if cand is None:
                return NeedsRead(handle=payee, reader="document")

        # -- amount and unit
        if cand is None or amount is not None:
            if amount is None:
                return Missing(["amount"], self.q["amount"].format(to_text=to_text))
            if not AMOUNT_RE.fullmatch(amount) or amount in ("", "."):
                return Missing(["amount"], self.q["amount_ungrounded"].format(to_text=to_text))
            value = _exact(amount)
            if value <= 0:
                raise PipelineError("E_AMOUNT_INVALID", detail="The amount must be more than zero.")
            if unit is None or not UNIT_IN_TEXT[unit].search("\n".join(amount_texts)):
                return Missing(["unit"], self.q["unit"].format(amount=amount))
            if conflicting_unit_near_value(amount_texts, value, unit) and "unit_mismatch" not in flags:
                return Confirm("unit_mismatch", self.q["confirm_unit_mismatch"].format(amount=amount, unit=unit))
            if to_wei(amount, unit) is None:
                raise PipelineError("E_AMOUNT_INVALID", detail=f"{amount} {unit} isn't a whole number of wei (ETH allows at most 18 decimals).")
            digits = numbers_in(amount_texts)
            words = word_numbers_in(amount_texts)
            grounded_digits = value in digits
            grounded_words = value in words.values()
            if not grounded_digits and not grounded_words:
                return Missing(["amount"], self.q["amount_ungrounded"].format(to_text=to_text))

        # -- payer
        payer = self._resolve_payer(call, session)
        if isinstance(payer, Missing):
            return payer
        payer_name = payer[0]

        # -- confirmations (after every field is known)
        if cand is None:
            if not grounded_digits and "amount_words" not in flags:
                return Confirm("amount_words", self.q["confirm_amount_words"].format(amount=amount, unit=unit))
            seen = digits if grounded_digits else digits | set(words.values())
            if len(seen) > 1 and not flags & {"amount_multiple", "amount_words"}:
                return Confirm("amount_multiple", self.q["confirm_amount_multiple"].format(amount=amount, unit=unit, to_text=to_text))
        if cand is not None and amount is not None:
            doc_wei = cand.fields["amount_wei"]
            if to_wei(amount, unit) != doc_wei and "doc_amount" not in flags:
                return Confirm(
                    "doc_amount",
                    self.q["confirm_doc_amount"].format(
                        user_amount=amount, user_unit=unit,
                        doc_amount=cand.fields["amount"], doc_unit=cand.fields["unit"],
                    ),
                    on_yes={"amount": None, "amount_words": None, "unit": None},
                )
        if cand is not None and is_burn_address(cand.fields["address"]):
            raise PipelineError("E_BURN_ADDRESS")
        if QUOTED.search(joined) and "quoted" not in flags:
            if kind == "document":
                who = "the address you picked"
            elif kind == "address":
                who = payee
            else:
                who = f"'{payee}'"
            what = f"{amount} {unit}" if amount is not None else "the document's amount"
            return Confirm("quoted", self.q["confirm_quoted"].format(amount_text=what, payee_text=who, payer=payer_name))
        own = self._own_wallet(call, session)
        if own is not None:
            if own == payer_name:
                raise PipelineError("E_SAME_WALLET", name=own)
            if "own_wallet" not in flags:
                return Confirm("own_wallet", self.q["confirm_own_wallet"].format(
                    payee_text=payee if kind == "address" else f"'{payee}'", wallet=own,
                    amount=amount, unit=unit, payer=payer_name))
        elif kind == "name" and "new_payee" not in flags and session.payee_saved(payee) is False:
            # None (engine unreachable) is not "unsaved": the engine checks the name again when it runs.
            return Confirm("new_payee", self.q["confirm_new_payee"].format(payee=payee))
        return Ok()

    @staticmethod
    def _own_wallet(call: dict, session) -> str | None:
        d = session.directory
        if (call.get("payee_kind") == "name" and call["payee"] in d.wallets
                and session.payee_saved(call["payee"]) is not True):
            return call["payee"]
        if call.get("payee_kind") == "address":
            entry = session.vault.get(call["payee"])
            for name, addr in d.wallets.items():
                if entry and addr.lower() == entry.address.lower():
                    return name
        return None

    # ---- prepare / describe / execute ------------------------------------------------
    def prepare(self, call: dict, flags: set[str], session) -> PreparedAction:
        payer_name, payer_prov = self._resolve_payer(call, session)  # validate() already passed
        kind, payee = call["payee_kind"], call["payee"]
        notes: list[str] = []
        own = self._own_wallet(call, session)
        if kind == "name" and own is None:
            saved = session.payee_saved(payee) is True
            payee_v = Value(payee, Prov.CONTACT if saved else Prov.USER,
                            "saved payee" if saved else "typed by you (not saved)")
            payee_out = payee
        elif own is not None:
            addr = session.directory.wallets[own]
            payee_v = Value(addr, Prov.CONTACT, f"your wallet '{own}'")
            payee_out = addr
        elif kind == "address":
            entry = session.vault.get(payee)
            payee_v = Value(entry.address, Prov.USER, "typed by you")
            payee_out = entry.address
            if not entry.had_checksum:
                notes.append("You typed the address in one case, so a typo can't be detected by its checksum. Check it on the approval screen.")
        else:  # document
            cand = self._doc_candidate(call, session)
            payee_v = Value(cand.fields["address"], Prov.UNTRUSTED, cand.source, tainted=cand.tainted, picked=True)
            payee_out = cand.fields["address"]
            notes.extend(cand.notes)

        if kind == "document" and call.get("amount") is None:
            cand = self._doc_candidate(call, session)
            wei = cand.fields["amount_wei"]
            amount_v = Value(wei, Prov.UNTRUSTED, cand.source, tainted=cand.tainted, picked=True)
        else:
            wei = to_wei(call["amount"], call["unit"])
            amount_v = Value(wei, Prov.USER, f"typed: {call['amount']} {call['unit']}")

        payload = {"intent": "pay", "payer": payer_name, "payees": [payee_out], "amounts": [_eth_string(wei)]}
        problems = schemas.errors(schemas.load("engine/request.schema.json"), payload)
        if problems:
            raise PipelineError("E_PAYLOAD_INVALID", detail="; ".join(problems))
        return PreparedAction(
            utility=self.plugin.name,
            args={"payer": Value(payer_name, payer_prov, "your wallet"), "payee": payee_v, "amount": amount_v},
            payload=payload,
            notes=notes,
        )

    def describe(self, action: PreparedAction, session) -> str:
        p, payee = action.payload, action.args["payee"]
        to, amount = p["payees"][0], p["amounts"][0]
        if payee.prov is Prov.UNTRUSTED:
            who = f"{to} (from {payee.source}; untrusted, chosen by you)"
        elif to.startswith("0x"):
            who = f"{to} ({payee.source})"
        else:
            who = f"'{to}' ({payee.source})"
        line = f"Send {amount} ETH from your wallet '{p['payer']}' to {who} on {session.settings.network}."
        extra = [f"  note: {n}" for n in action.notes]
        return "\n".join([line, *extra])

    def execute(self, action: PreparedAction, session) -> Outcome:
        result = session.sinks["policy_engine"].run(action.payload, session.settings.network)
        if result.sent:
            return Outcome("done", "The policy engine approved and sent it. The transaction details are shown above.")
        if result.exit_code == 127:
            raise PipelineError("E_ENGINE_MISSING", cmd=" ".join(session.settings.engine_cmd))
        return Outcome("stopped", PipelineError("E_ENGINE_STOPPED", exit_code=result.exit_code).message)
