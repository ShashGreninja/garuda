"""The pipeline's side of the engine contract: one pydantic model per intent.

Source of truth: reference/PIPELINE-OUTPUT.md (section 3, the intent registry, and
section 4.1). The engine re-validates everything (`policy-engine/engine/src/input/`);
these models are stricter where the doc says the pipeline must emit the
canonical form (lowercase names, uppercase assets, EIP-55 addresses).

`PipelineOutput` is the discriminated union; `parse_output()` validates a dict
and `dump()` turns a model into the exact JSON object the engine receives.
Nothing is ever built by hand from model text: the gate goes through here.

Kept in sync by pipeline/tests/catalog/test_contract.py, which runs every file in
pipeline-outputs/valid (must pass) and pipeline-outputs/invalid (must fail),
the same files the engine's `cargo test` reads.
"""
from __future__ import annotations

import json
import re
from datetime import date
from decimal import Decimal, InvalidOperation
from typing import Annotated, Literal, Union

from eth_utils import is_checksum_address
from pydantic import (BaseModel, ConfigDict, Field, StrictBool, StrictFloat, StrictInt, StrictStr,
                      TypeAdapter, ValidationError, field_validator, model_validator)

MAX_PAYEES = 100          # input::MAX_PAYEES (D50)
MAX_CHANGES = 20          # input/directory.rs MAX_CHANGES
MAX_COUNT = 1000          # PIPELINE-OUTPUT 3.1 (I10)
MAX_ALIGN_DAYS = 31
MAX_META = 32
MAX_META_TEXT = 8 * 1024
MAX_META_TOTAL = 32 * 1024
MAX_META_LIST = 16
MAX_SQL = 8 * 1024

NAME_RE = re.compile(r"^[a-z0-9 _-]{1,32}$")
ADDRESS_RE = re.compile(r"^0[xX][0-9a-fA-F]{40}$")
AMOUNT_RE = re.compile(r"^[0-9]+(?:\.[0-9]{1,18})?$")
ASSET_RE = re.compile(r"^[A-Z0-9]{1,11}$")
DATE_RE = re.compile(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$")
MONTH_RE = re.compile(r"^[0-9]{4}-(0[1-9]|1[0-2])$")
SINCE_RE = re.compile(r"^(?:[1-9][0-9]{0,3}[dh]|[0-9]{4}-[0-9]{2}(?:-[0-9]{2})?)$")
# `activity.since` (daemon/activity.rs `since_secs`): a span back from now, or a UTC day.
ACTIVITY_SINCE_RE = re.compile(r"^(?:[1-9][0-9]{0,3}[mhdw]|[0-9]{4}-[0-9]{2}-[0-9]{2})$")
DIRECTIONS = ("in", "out", "all")   # input/read.rs DIRECTIONS
MAX_ACTIVITY = 500                  # input/read.rs MAX_ACTIVITY
TX_HASH_RE = re.compile(r"^0x[0-9a-fA-F]{64}$")
MANDATE_ID_RE = re.compile(r"^#[0-9]{1,12}$")
ENS_LABEL_RE = re.compile(r"^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$")
MAX_ENS = 255
MAX_URL = 512
META_ID_RE = re.compile(r"^[1-9][0-9]{2}$")

STATUS_SECTIONS = ("wallets", "caps", "mandates", "deposits", "pending", "settings", "tags", "payees",
                   "requests")
# Pinned testnets (policy-engine cast.rs, D92). Never a mainnet.
NETWORKS = ("sepolia", "anvil", "ephemery", "hoodi")


# ---- shared field rules (PIPELINE-OUTPUT section 1) ------------------------------------
def check_name(v: str) -> str:
    if not isinstance(v, str) or not NAME_RE.fullmatch(v) or v != v.strip():
        raise ValueError("a name is 1-32 of a-z 0-9 space _ - (lowercase, trimmed)")
    return v


def check_address(v: str) -> str:
    if not isinstance(v, str) or not ADDRESS_RE.fullmatch(v):
        raise ValueError("an address is 0x followed by 40 hex characters")
    body = v[2:]
    if body != body.lower() and not is_checksum_address("0x" + body):
        raise ValueError("the address fails its EIP-55 checksum")
    return v


def check_ens(v: str) -> str:
    """An ASCII .eth name in canonical form (PIPELINE-OUTPUT section 1, policy engine D106)."""
    labels = v.split(".") if isinstance(v, str) else []
    if (len(labels) < 2 or labels[-1] != "eth" or len(v.encode()) > MAX_ENS
            or not all(ENS_LABEL_RE.fullmatch(lb) for lb in labels)):
        raise ValueError("an ENS name is lowercase labels of a-z 0-9 - ending in .eth, like alice.eth")
    return v


def check_payee(v: str) -> str:
    if isinstance(v, str) and v[:2].lower() == "0x":
        return check_address(v)
    if isinstance(v, str) and "." in v:
        return check_ens(v)
    return check_name(v)


def check_amount(v: str) -> str:
    if not isinstance(v, str) or not AMOUNT_RE.fullmatch(v):
        raise ValueError("an amount is a decimal string like 0.25 (at most 18 decimals)")
    if Decimal(v) <= 0:
        raise ValueError("an amount must be more than 0")
    return v


def check_asset(v: str) -> str:
    if not isinstance(v, str) or not ASSET_RE.fullmatch(v):
        raise ValueError("an asset is 1-11 uppercase letters or digits, like ETH or USDC")
    return v


# Decimals of the assets the engine pays (policy engine D187, D188); any other symbol is
# answered `unsupported` by the engine.
ASSET_DECIMALS = {"ETH": 18, "USDC": 6, "USDT": 6}
# The tokens among them, lowercase: each has caps beside the ETH ones (`usdc_tx_cap`, ...).
TOKENS = tuple(a.lower() for a in ASSET_DECIMALS if a != "ETH")


def check_asset_amount(amount: str, asset: str) -> str:
    """An amount with no more decimals than its asset has (USDC, USDT: 6)."""
    check_amount(amount)
    places = ASSET_DECIMALS.get(asset.upper(), 18)
    frac = amount.split(".", 1)[1] if "." in amount else ""
    if len(frac) > places:
        raise ValueError(f"a {asset.upper()} amount has at most {places} decimals")
    return amount


def check_date(v: str) -> str:
    if not isinstance(v, str) or not DATE_RE.fullmatch(v):
        raise ValueError("a date is YYYY-MM-DD")
    try:
        date.fromisoformat(v)
    except ValueError as exc:
        raise ValueError("not a real calendar date") from exc
    return v


def check_cap_change(v: str) -> str:
    if isinstance(v, str) and v == "none":
        return v
    return check_amount(v)


def wei(amount: str) -> int:
    try:
        return int(Decimal(amount) * 10**18)
    except InvalidOperation as exc:  # pragma: no cover - validated first
        raise ValueError("not an amount") from exc


Name = Annotated[StrictStr, Field(json_schema_extra={"pattern": NAME_RE.pattern})]
MetaScalar = StrictStr | StrictInt | StrictFloat | StrictBool
MetaValue = MetaScalar | list[MetaScalar]


class _Strict(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True)


class _Envelope(_Strict):
    requested_at: StrictInt = Field(ge=0)
    meta: dict[str, MetaValue] | None = None

    @field_validator("meta")
    @classmethod
    def _meta(cls, v):
        if v is None:
            return v
        if len(v) > MAX_META:
            raise ValueError(f"meta has more than {MAX_META} entries")
        total = 0
        for k, val in v.items():
            if not META_ID_RE.fullmatch(k):
                raise ValueError(f"meta id {k!r} is not an id from 100 to 999")
            if isinstance(val, list) and len(val) > MAX_META_LIST:
                raise ValueError(f"meta {k}: a list holds at most {MAX_META_LIST} values")
            text = val if isinstance(val, str) else json.dumps(val, separators=(",", ":"))
            if len(text.encode()) > MAX_META_TEXT:
                raise ValueError(f"meta {k} is over {MAX_META_TEXT} bytes")
            total += len(text.encode())
        if total > MAX_META_TOTAL:
            raise ValueError(f"meta is over {MAX_META_TOTAL} bytes in all")
        return v


def _same_lengths(n: int, **lists) -> None:
    for name, lst in lists.items():
        if lst is not None and len(lst) != n:
            raise ValueError(f"payees has {n} entries but {name} has {len(lst)}")


def _unique_payees(payees: list[str]) -> None:
    seen: dict[str, int] = {}
    for i, p in enumerate(payees):
        key = p.lower()
        if key in seen:
            raise ValueError(f"payees[{i}] repeats payees[{seen[key]}]: a payee may appear only once")
        seen[key] = i


# ---- actions ------------------------------------------------------------------------------
class PayOutput(_Envelope):
    intent: Literal["pay"]
    payer: StrictStr
    payees: list[StrictStr] = Field(min_length=1, max_length=MAX_PAYEES)
    amounts: list[StrictStr] = Field(min_length=1, max_length=MAX_PAYEES)
    tags: list[StrictStr | None] | None = None
    assets: list[StrictStr] | None = None

    @model_validator(mode="after")
    def _check(self):
        check_name(self.payer)
        n = len(self.payees)
        _same_lengths(n, amounts=self.amounts, tags=self.tags, assets=self.assets)
        for i, p in enumerate(self.payees):
            _at(f"payees[{i}]", check_payee, p)
        for i, a in enumerate(self.amounts):
            _at(f"amounts[{i}]", check_amount, a)
        for i, t in enumerate(self.tags or []):
            if t is not None:
                _at(f"tags[{i}]", check_name, t)
        for i, a in enumerate(self.assets or []):
            _at(f"assets[{i}]", check_asset, a)
            _at(f"amounts[{i}]", lambda v, a=a: check_asset_amount(v, a), self.amounts[i])
        _unique_payees(self.payees)
        return self


class RecurringOutput(_Envelope):
    intent: Literal["recurring"]
    payer: StrictStr
    payees: list[StrictStr] = Field(min_length=1, max_length=MAX_PAYEES)
    amounts: list[StrictStr] = Field(min_length=1, max_length=MAX_PAYEES)
    starts: list[StrictStr] = Field(min_length=1, max_length=MAX_PAYEES)
    every: list[Literal["day", "week", "month"]] = Field(min_length=1, max_length=MAX_PAYEES)
    counts: list[StrictInt] = Field(min_length=1, max_length=MAX_PAYEES)
    caps: list[StrictStr] = Field(min_length=1, max_length=MAX_PAYEES)
    method: Literal["7702", "batch_payer"] | None = None
    deposit_cycles: StrictInt | None = Field(default=None, ge=1)
    align_days: StrictInt | None = Field(default=None, ge=0, le=MAX_ALIGN_DAYS)
    skip_missed: StrictBool | None = None
    tags: list[StrictStr | None] | None = None
    assets: list[StrictStr] | None = None

    @model_validator(mode="after")
    def _check(self):
        check_name(self.payer)
        n = len(self.payees)
        _same_lengths(n, amounts=self.amounts, starts=self.starts, every=self.every, counts=self.counts,
                      caps=self.caps, tags=self.tags, assets=self.assets)
        for i in range(n):
            _at(f"payees[{i}]", check_payee, self.payees[i])
            _at(f"amounts[{i}]", check_amount, self.amounts[i])
            _at(f"caps[{i}]", check_amount, self.caps[i])
            _at(f"starts[{i}]", check_date, self.starts[i])
            if not 1 <= self.counts[i] <= MAX_COUNT:
                raise ValueError(f"counts[{i}]: must be 1 to {MAX_COUNT}")
            if Decimal(self.amounts[i]) > Decimal(self.caps[i]):
                raise ValueError(f"amounts[{i}] is above caps[{i}]")
        for i, t in enumerate(self.tags or []):
            if t is not None:
                _at(f"tags[{i}]", check_name, t)
        for i, a in enumerate(self.assets or []):
            _at(f"assets[{i}]", check_asset, a)
        if self.method in (None, "7702") and (
            self.deposit_cycles is not None or self.align_days is not None or self.skip_missed is not None
        ):
            raise ValueError("deposit_cycles, align_days and skip_missed need method \"batch_payer\"")
        _unique_payees(self.payees)
        return self


class _Change(_Strict):
    pass


class PayeeAdd(_Change):
    change: Literal["payee_add"]
    name: StrictStr | None = None         # may be left out with ens: the name's first label
    address: StrictStr | None = None
    ens: StrictStr | None = None
    tx_cap: StrictStr | None = None
    weekly_cap: StrictStr | None = None
    # In USDC and USDT (policy engine D187, D188): given exactly when the ETH cap of the same
    # kind is.
    usdc_tx_cap: StrictStr | None = None
    usdc_weekly_cap: StrictStr | None = None
    usdt_tx_cap: StrictStr | None = None
    usdt_weekly_cap: StrictStr | None = None

    @model_validator(mode="after")
    def _check(self):
        if (self.address is None) == (self.ens is None):
            raise ValueError("payee_add takes address or ens, exactly one")
        for kind in ("tx", "weekly"):
            for token in TOKENS:
                f = f"{token}_{kind}_cap"
                if (getattr(self, f"{kind}_cap") is None) != (getattr(self, f) is None):
                    raise ValueError(f"payee_add sets {kind}_cap and {f} together, or neither")
                if getattr(self, f) is not None:
                    _at(f, lambda v, t=token: check_asset_amount(v, t), getattr(self, f))
        if self.address is not None:
            _at("address", check_address, self.address)
            if self.name is None:
                raise ValueError("payee_add with an address needs name")
        else:
            _at("ens", check_ens, self.ens)
        if self.name is not None:
            _at("name", check_name, self.name)
        for f in ("tx_cap", "weekly_cap"):
            if getattr(self, f) is not None:
                _at(f, check_amount, getattr(self, f))
        return self


class _CapChange(_Change):
    name: StrictStr
    tx_cap: StrictStr | None = None
    weekly_cap: StrictStr | None = None

    @model_validator(mode="after")
    def _check(self):
        check_name(self.name)
        caps = ("tx_cap", "weekly_cap") + tuple(f"{t}_{k}_cap" for t in TOKENS for k in ("tx", "weekly"))
        if all(getattr(self, f, None) is None for f in caps):
            raise ValueError(f"{self.change} changes no cap")
        for f in caps:
            if getattr(self, f, None) is not None:
                _at(f, check_cap_change, getattr(self, f))
        return self


class PayeeSetCap(_CapChange):
    change: Literal["payee_set_cap"]
    # In USDC and USDT (policy engine D187, D188). The engine refuses a result that leaves a
    # cap kind set in only some of ETH, USDC and USDT.
    usdc_tx_cap: StrictStr | None = None
    usdc_weekly_cap: StrictStr | None = None
    usdt_tx_cap: StrictStr | None = None
    usdt_weekly_cap: StrictStr | None = None


class WalletSetCap(_CapChange):
    """A wallet's own limits over everything it sends, any payee (policy engine D205): the same
    fields and rules as a payee's caps."""
    change: Literal["wallet_set_cap"]
    usdc_tx_cap: StrictStr | None = None
    usdc_weekly_cap: StrictStr | None = None
    usdt_tx_cap: StrictStr | None = None
    usdt_weekly_cap: StrictStr | None = None


class _OneName(_Change):
    name: StrictStr

    @model_validator(mode="after")
    def _check(self):
        check_name(self.name)
        return self


class PayeeRemove(_OneName):
    change: Literal["payee_remove"]


class TagAdd(_OneName):
    change: Literal["tag_add"]


class TagRemove(_OneName):
    change: Literal["tag_remove"]


class _Rename(_Change):
    name: StrictStr
    new_name: StrictStr

    @model_validator(mode="after")
    def _check(self):
        check_name(self.name)
        _at("new_name", check_name, self.new_name)
        return self


class PayeeRename(_Rename):
    change: Literal["payee_rename"]


class TagRename(_Rename):
    change: Literal["tag_rename"]


class TagLink(_Change):
    change: Literal["tag_link"]
    payee: StrictStr
    tag: StrictStr

    @model_validator(mode="after")
    def _check(self):
        _at("payee", check_payee, self.payee)
        _at("tag", check_name, self.tag)
        return self


class TagUnlink(_Change):
    change: Literal["tag_unlink"]
    payee: StrictStr

    @model_validator(mode="after")
    def _check(self):
        _at("payee", check_payee, self.payee)
        return self


DirectoryChange = Annotated[
    Union[PayeeAdd, PayeeSetCap, PayeeRemove, TagAdd, TagLink, TagUnlink, PayeeRename, TagRemove,
          TagRename, WalletSetCap],
    Field(discriminator="change"),
]


class DirectoryOutput(_Envelope):
    """Saved payees and tags (PIPELINE-OUTPUT 3.2; `config` before policy engine D135)."""
    intent: Literal["directory"]
    changes: list[DirectoryChange] = Field(min_length=1, max_length=MAX_CHANGES)


class SwapOutput(_Envelope):
    intent: Literal["swap"]
    payer: StrictStr
    sell: StrictStr
    buy: StrictStr
    exact: Literal["sell", "buy"]
    amount: StrictStr

    @model_validator(mode="after")
    def _check(self):
        check_name(self.payer)
        _at("sell", check_asset, self.sell)
        _at("buy", check_asset, self.buy)
        _at("amount", check_amount, self.amount)
        if self.sell == self.buy:
            raise ValueError("sell and buy are the same asset")
        return self


class MandateOutput(_Envelope):
    intent: Literal["mandate"]
    payer: StrictStr
    action: Literal["pause", "resume", "cancel", "revoke"]
    mandates: list[StrictStr] | None = Field(default=None, max_length=MAX_PAYEES)
    pay_missed: StrictBool | None = None

    @model_validator(mode="after")
    def _check(self):
        check_name(self.payer)
        refs = self.mandates or []
        if self.action == "revoke" and refs:
            raise ValueError("revoke ends every mandate of the wallet; leave out mandates")
        if self.action != "revoke" and not refs:
            raise ValueError("mandates is empty")
        if self.pay_missed is not None and self.action != "resume":
            raise ValueError("pay_missed goes with action \"resume\" only")
        for i, m in enumerate(refs):
            if not MANDATE_ID_RE.fullmatch(m):
                _at(f"mandates[{i}]", check_payee, m)
        return self


class DepositOutput(_Envelope):
    intent: Literal["deposit"]
    payer: StrictStr
    action: Literal["fund", "withdraw", "rotate"]
    deposit: StrictStr | None = None
    gas: StrictStr | None = None
    amount: StrictStr | None = None
    sweep_gas: StrictBool | None = None

    @model_validator(mode="after")
    def _check(self):
        check_name(self.payer)
        if self.action == "fund":
            if self.deposit is None and self.gas is None:
                raise ValueError("fund needs deposit and/or gas")
            if self.amount is not None or self.sweep_gas is not None:
                raise ValueError("amount and sweep_gas go with action \"withdraw\"")
            for f in ("deposit", "gas"):
                if getattr(self, f) is not None:
                    _at(f, check_amount, getattr(self, f))
        elif self.action == "rotate":
            if any(getattr(self, f) is not None for f in ("deposit", "gas", "amount", "sweep_gas")):
                raise ValueError("rotate takes no other field")
        else:
            if self.deposit is not None or self.gas is not None:
                raise ValueError("deposit and gas go with action \"fund\"")
            if self.amount is None:
                raise ValueError("withdraw needs amount (a decimal or \"all\")")
            if self.amount != "all":
                _at("amount", check_amount, self.amount)
        return self


class TxControlOutput(_Envelope):
    intent: Literal["tx_control"]
    action: Literal["speed_up", "cancel", "clear_pending"]
    target: StrictStr | None = None

    @model_validator(mode="after")
    def _check(self):
        if self.action == "clear_pending":
            if self.target is not None:
                raise ValueError("clear_pending takes no target")
            return self
        if self.target is None:
            raise ValueError(f"{self.action} needs target (\"stuck\" or a 0x transaction hash)")
        if self.target != "stuck" and not TX_HASH_RE.fullmatch(self.target):
            raise ValueError("target must be \"stuck\" or a 0x transaction hash")
        return self


class RequestOutput(_Envelope):
    """PIPELINE-OUTPUT 3.6: ask someone to pay the user, or close such a request."""
    intent: Literal["request"]
    action: Literal["create", "mark_paid", "cancel"] | None = None   # absent = create
    wallet: StrictStr | None = None
    counterparty: StrictStr | None = None
    amount: StrictStr | None = None
    asset: StrictStr | None = None
    id: StrictInt | None = Field(default=None, ge=1)

    @model_validator(mode="after")
    def _check(self):
        if self.action in (None, "create"):
            if self.id is not None:
                raise ValueError("id goes with action \"mark_paid\" or \"cancel\"")
            for f in ("wallet", "counterparty", "amount"):
                if getattr(self, f) is None:
                    raise ValueError(f"create needs {f}")
            _at("wallet", check_name, self.wallet)
            _at("counterparty", check_payee, self.counterparty)
            if self.asset is not None:
                _at("asset", check_asset, self.asset)
            # In the asset's decimals (D188): USDC and USDT have 6.
            _at("amount", lambda v: check_asset_amount(v, self.asset or "ETH"), self.amount)
        else:
            if any(getattr(self, f) is not None for f in ("wallet", "counterparty", "amount", "asset")):
                raise ValueError(f"{self.action} takes only id")
            if self.id is None:
                raise ValueError(f"{self.action} needs id (the request's number)")
        return self


class WalletOutput(_Envelope):
    """Add an existing Foundry keystore the user picks on the engine's prompt (D53)."""
    intent: Literal["wallet"]
    action: Literal["add"]
    name: StrictStr

    @model_validator(mode="after")
    def _check(self):
        _at("name", check_name, self.name)
        if " " in self.name:
            raise ValueError("name: a wallet name has no spaces")
        return self


class NetworkOutput(_Envelope):
    intent: Literal["network"]
    action: Literal["use", "add_rpc", "remove_rpc", "calibrate"]
    network: Literal[NETWORKS]  # type: ignore[valid-type]
    rpc: StrictStr | None = None
    url: StrictStr | None = None

    @model_validator(mode="after")
    def _check(self):
        if self.rpc is not None:
            _at("rpc", check_name, self.rpc)
        if self.action == "use" and self.url is not None:
            raise ValueError("url goes with action \"add_rpc\" only")
        if self.action == "add_rpc":
            if self.rpc is None or self.url is None or not self.url.startswith(("https://", "http://")):
                raise ValueError("add_rpc needs rpc (a name) and an http(s) url")
            if len(self.url.encode()) > MAX_URL or any(c.isspace() for c in self.url):
                raise ValueError(f"url is at most {MAX_URL} bytes, with no spaces")
        if self.action == "remove_rpc" and (self.rpc is None or self.url is not None):
            raise ValueError("remove_rpc needs rpc and no url")
        if self.action == "calibrate" and (self.rpc is not None or self.url is not None):
            raise ValueError("calibrate takes neither rpc nor url")
        return self


class SettingsOutput(_Envelope):
    """PIPELINE-OUTPUT 3.7: one sensitive switch. Never a password: the engine asks for it."""
    intent: Literal["settings"]
    action: Literal["change_password", "allow_reads", "deny_reads", "unflag"]


class PreferencesOutput(_Envelope):
    """PIPELINE-OUTPUT 3.7: saved defaults; an absent field stays as it is."""
    intent: Literal["preferences"]
    batch_mode: Literal["A", "B", "B.1", "B.2", "ask"] | None = None
    recurring_method: Literal["7702", "batch_payer", "ask"] | None = None
    watchdog: StrictBool | None = None
    speedup_limit: Literal["economy", "normal", "express"] | None = None
    # Policy engine D206, D207: who can be paid without a step, and how long a new payee waits.
    unsaved_payees: Literal["allow", "password", "block"] | None = None
    payee_cooloff_hours: StrictInt | None = Field(default=None, ge=0, le=168)

    @model_validator(mode="after")
    def _check(self):
        if (self.batch_mode is None and self.recurring_method is None and self.watchdog is None
                and self.speedup_limit is None and self.unsaved_payees is None
                and self.payee_cooloff_hours is None):
            raise ValueError("preferences changes nothing: give batch_mode, recurring_method, watchdog, "
                             "speedup_limit, unsaved_payees or payee_cooloff_hours")
        return self


# ---- reads ----------------------------------------------------------------------------------
class StatusOutput(_Envelope):
    intent: Literal["status"]
    sections: list[Literal[STATUS_SECTIONS]] | None = None  # type: ignore[valid-type]
    payees: list[StrictStr] | None = Field(default=None, max_length=MAX_PAYEES)

    @model_validator(mode="after")
    def _check(self):
        for i, p in enumerate(self.payees or []):
            _at(f"payees[{i}]", check_payee, p)
        return self


class HistoryOutput(_Envelope):
    intent: Literal["history"]
    since: StrictStr | None = None
    until: StrictStr | None = None
    month: StrictStr | None = None
    tags: list[StrictStr] | None = Field(default=None, max_length=16)
    payee: StrictStr | None = None
    status: StrictStr | None = None
    limit: StrictInt | None = Field(default=None, ge=0, le=1000)
    direction: Literal[DIRECTIONS] | None = None  # type: ignore[valid-type]

    @model_validator(mode="after")
    def _check(self):
        if self.since is not None and not SINCE_RE.fullmatch(self.since):
            raise ValueError("since is 7d, 24h, 2026-06 or 2026-06-01")
        if self.until is not None:
            _at("until", check_date, self.until)
        if self.month is not None and not MONTH_RE.fullmatch(self.month):
            raise ValueError("month is YYYY-MM")
        for i, t in enumerate(self.tags or []):
            _at(f"tags[{i}]", check_name, t)
        if self.payee is not None:
            _at("payee", check_payee, self.payee)
        if self.status is not None and not re.fullmatch(r"[a-z_]{1,20}", self.status):
            raise ValueError("status is a word like pending or sent")
        return self


class ActivityOutput(_Envelope):
    """PIPELINE-OUTPUT 3.9: transfers the Ephemery chain indexer saw for the user's wallets."""
    intent: Literal["activity"]
    wallets: list[StrictStr] | None = Field(default=None, max_length=32)
    direction: Literal[DIRECTIONS] | None = None  # type: ignore[valid-type]
    counterparty: StrictStr | None = None
    unsynced: StrictBool | None = None
    since: StrictStr | None = None
    limit: StrictInt | None = Field(default=None, ge=0, le=MAX_ACTIVITY)

    @model_validator(mode="after")
    def _check(self):
        for i, w in enumerate(self.wallets or []):
            _at(f"wallets[{i}]", check_name, w)
        if self.counterparty is not None:
            _at("counterparty", check_payee, self.counterparty)
        if self.since is not None and not ACTIVITY_SINCE_RE.fullmatch(self.since.strip()):
            raise ValueError("since is 7d, 24h, 30m, 2w or YYYY-MM-DD")
        return self


class InsightOutput(_Envelope):
    intent: Literal["insight"]
    sql: StrictStr = Field(min_length=1, max_length=MAX_SQL)

    @model_validator(mode="after")
    def _check(self):
        head = self.sql.lstrip().split(None, 1)[0].lower() if self.sql.strip() else ""
        if head not in ("select", "with"):
            raise ValueError("sql must be one SELECT")
        return self


class RateOutput(_Envelope):
    intent: Literal["rate"]
    base: StrictStr
    quote: StrictStr
    amount: StrictStr | None = None

    @model_validator(mode="after")
    def _check(self):
        _at("base", check_asset, self.base)
        _at("quote", check_asset, self.quote)
        if self.amount is not None:
            _at("amount", check_amount, self.amount)
        if self.base == self.quote:
            raise ValueError("base and quote are the same asset")
        return self


PipelineOutput = Annotated[
    Union[PayOutput, RecurringOutput, DirectoryOutput, SwapOutput, MandateOutput, DepositOutput,
          TxControlOutput, NetworkOutput, RequestOutput, WalletOutput, SettingsOutput, PreferencesOutput,
          StatusOutput, HistoryOutput, InsightOutput, ActivityOutput, RateOutput],
    Field(discriminator="intent"),
]
MODELS: dict[str, type[_Envelope]] = {
    "pay": PayOutput, "recurring": RecurringOutput, "directory": DirectoryOutput, "swap": SwapOutput,
    "mandate": MandateOutput, "deposit": DepositOutput, "tx_control": TxControlOutput,
    "network": NetworkOutput, "request": RequestOutput, "wallet": WalletOutput,
    "settings": SettingsOutput, "preferences": PreferencesOutput, "status": StatusOutput, "history": HistoryOutput,
    "insight": InsightOutput, "activity": ActivityOutput, "rate": RateOutput,
}
_ADAPTER = TypeAdapter(PipelineOutput)


def _at(where: str, check, value) -> None:
    try:
        check(value)
    except ValueError as exc:
        raise ValueError(f"{where}: {exc}") from None


def parse_output(data: object) -> _Envelope:
    """Validate one pipeline output. Raises ValueError with a message that never echoes values."""
    try:
        return _ADAPTER.validate_python(data)
    except ValidationError as exc:
        raise ValueError(summarize(exc)) from None


def summarize(exc: ValidationError, limit: int = 4) -> str:
    out = []
    for err in exc.errors(include_input=False, include_url=False)[:limit]:
        where = ".".join(str(p) for p in err.get("loc", ()) if not str(p).endswith("Output")) or "(root)"
        msg = err.get("msg", "invalid").removeprefix("Value error, ")
        out.append(f"{where}: {msg}")
    return "; ".join(out)


def dump(model: _Envelope) -> dict:
    """The exact object the engine receives: unset optional fields are left out."""
    return model.model_dump(mode="json", exclude_none=True)


def json_schemas() -> dict[str, dict]:
    """One JSON Schema per intent, generated from the models (pipeline-outputs/schema/)."""
    return {name: model.model_json_schema() for name, model in MODELS.items()}


__all__ = ["MODELS", "NETWORKS", "PipelineOutput", "STATUS_SECTIONS", "check_address", "check_amount",
           "check_ens", "check_name", "check_payee", "dump", "json_schemas", "parse_output", "wei"]
