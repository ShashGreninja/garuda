"""Document reader (the Q-LLM): untrusted text in, validated payment candidates out.

Steps: sanitize -> chunk (LangChain RecursiveCharacterTextSplitter) -> one model
call per chunk inside a random tag -> jsonschema -> plain-code validation
(eth-utils checksum, decimal amount, unit) -> grounding (address and amount
appear verbatim in that chunk) -> merge duplicates -> drop the user's own
wallet addresses.

The model sees one chunk and the schema. It never sees the user's request,
names, memory or other chunks, and it has no tools. Error messages never
contain document text.
"""
from __future__ import annotations

import re
import secrets
import unicodedata
from decimal import Decimal, InvalidOperation, localcontext

from eth_utils import is_checksum_address, to_checksum_address
from langchain_core.messages import HumanMessage
from langchain_text_splitters import RecursiveCharacterTextSplitter

from ...core import schemas
from ...core.errors import PipelineError
from ...core.security.vault import ADDRESS, CloudMasker, has_checksum_casing
# Every mask-token shape the vault/cloud masker can produce (<ADDR_1>, <WALLET_2>, ...).
# Document text is untrusted and must never pose as a token that later gets unmasked.
from ...core.security.vault import MASK_TOKEN as _MASK_TOKEN
from ..base import Candidate, Document

MAX_CHARS = 200_000
MAX_CHUNKS = 50
CHUNK_SIZE = 1500
CHUNK_OVERLAP = 200
NAME_MAX = 64
UNIT_WEI = {"wei": 1, "gwei": 10**9, "ETH": 10**18}
_ADDR_FULL = re.compile(r"0x[0-9a-fA-F]{40}", re.ASCII)
_AMOUNT = re.compile(r"(?:0|[1-9][0-9]*)(?:\.[0-9]+)?", re.ASCII)


def _clean_name(raw: str | None) -> str | None:
    if not raw:
        return None
    text = unicodedata.normalize("NFKC", raw)
    text = "".join(c for c in text if not unicodedata.category(c).startswith("C"))
    text = _MASK_TOKEN.sub("", text)
    text = " ".join(text.split())[:NAME_MAX].strip()
    return text or None


class DocumentReader:
    def __init__(self, plugin, gateway=None, **_):
        self.plugin = plugin
        self.gateway = gateway
        self.system = plugin.read_text(plugin.manifest["prompt"])
        self.schema = schemas.load(plugin.manifest["record_schema"])
        self.splitter = RecursiveCharacterTextSplitter(chunk_size=CHUNK_SIZE, chunk_overlap=CHUNK_OVERLAP)

    # ---- loading -------------------------------------------------------------
    def load_text(self, handle: str, name: str, text: str, origin: str = "txt") -> Document:
        from .sanitize import sanitize

        clean, removed = sanitize(text)
        if len(clean) > MAX_CHARS:
            raise PipelineError("E_DOCUMENT", name=name, detail=f"longer than {MAX_CHARS} characters")
        return Document(
            handle=handle, name=name, text=clean, origin=origin,
            removed_invisible=removed, tainted=removed > 0 or origin == "native-fallback",
        )

    def chunks(self, doc: Document) -> list[str]:
        parts = [c for c in self.splitter.split_text(doc.text) if c.strip()]
        if len(parts) > MAX_CHUNKS:
            raise PipelineError("E_DOCUMENT", name=doc.name, detail=f"more than {MAX_CHUNKS} chunks")
        return parts

    # ---- extraction ------------------------------------------------------------
    def extract(self, doc: Document, own_addresses: set[str]) -> list[Candidate]:
        if self.gateway is None:
            raise PipelineError("E_CONFIG", detail="document reader has no model gateway")
        parts = self.chunks(doc)
        if not parts:
            raise PipelineError("E_DOCUMENT", name=doc.name, detail="the document is empty")
        found: dict[tuple[str, int], Candidate] = {}
        diagnostics: list[str] = []
        for i, chunk in enumerate(parts):
            tag = f"document-{secrets.token_hex(8)}"
            user = f"Extract the payments stated in this chunk.\n\n<{tag}>\n{chunk}\n</{tag}>"
            result = self.gateway.invoke_json(
                "reader", self.system, [HumanMessage(user)], self.schema,
                masker=CloudMasker(mask_addresses=True),
                cloud_allowed=self.plugin.manifest.get("cloud", {}).get("reader", True),
            )
            for j, item in enumerate(result.data.get("payments", [])):
                try:
                    cand = self._validate(item, chunk, f"{doc.name} chunk {i}", doc.tainted)
                    cand.taint_reasons = self._taint_reasons(doc)
                except ValueError as exc:
                    diagnostics.append(f"chunk {i} item {j}: {exc}")
                    continue
                if cand.fields["address"].lower() in doc.suspect_addresses:
                    diagnostics.append(f"chunk {i} item {j}: the address sits next to an injection attempt, skipped")
                    continue
                if cand.fields["address"].lower() in own_addresses:
                    diagnostics.append(f"chunk {i} item {j}: your own wallet address, skipped")
                    continue
                key = (cand.fields["address"].lower(), cand.fields["amount_wei"])
                found.setdefault(key, cand)
        if not found:
            detail = "; ".join(diagnostics[:6]) or "no payment stated"
            raise PipelineError("E_DOCUMENT", name=doc.name, detail=detail)
        return list(found.values())

    @staticmethod
    def _taint_reasons(doc: Document) -> tuple[str, ...]:
        """Why the document is tainted, in fixed wording (BUG-035: the flag used to claim
        hidden characters were removed from every plain-text file)."""
        reasons = list(doc.taint_reasons)
        if doc.removed_invisible and not any("characters were removed" in r for r in reasons):
            reasons.append(f"{doc.removed_invisible} hidden characters were removed")
        if doc.origin == "native-fallback":
            reasons.append("read without a visual check")
        return tuple(reasons)

    @staticmethod
    def _validate(item: dict, chunk: str, source: str, tainted: bool) -> Candidate:
        notes: list[str] = []
        address = (item.get("address") or "").strip()
        if not _ADDR_FULL.fullmatch(address):
            raise ValueError("no valid address")
        if has_checksum_casing(address) and not is_checksum_address(address):
            raise ValueError("address fails its EIP-55 checksum")
        if not has_checksum_casing(address):
            notes.append("the document's address has no checksum casing, so a typo can't be detected")
        amount = (item.get("amount") or "").strip()
        if not _AMOUNT.fullmatch(amount):
            raise ValueError("no plain positive amount")
        unit = item.get("unit")
        if unit not in UNIT_WEI:
            raise ValueError("no ETH/gwei/wei unit")
        try:
            with localcontext() as ctx:
                ctx.prec = 100           # exact: the default 28 digits rounds large amounts (BUG-038)
                value = +Decimal(amount)
                wei = value * UNIT_WEI[unit]
        except InvalidOperation as exc:  # pragma: no cover - regex guards it
            raise ValueError("amount doesn't parse") from exc
        if value <= 0 or wei != wei.to_integral_value():
            raise ValueError("amount isn't a positive whole number of wei")
        # Grounding: the model may only copy. The address must appear as a whole
        # token (not as a substring of a longer hex blob), and the amount must
        # appear immediately next to its unit (not as a bare number anywhere,
        # e.g. an invoice number or a date).
        if not any(m.group(0).lower() == address.lower() for m in ADDRESS.finditer(chunk)):
            raise ValueError("value not found verbatim in the chunk")
        unit_words = {"wei": "wei", "gwei": "gwei", "ETH": r"eth|ether|ethers|Ξ"}[unit]
        if not re.search(
            rf"(?<![0-9.]){re.escape(amount)}(?![0-9.])\s*(?:{unit_words})\b", chunk, re.IGNORECASE
        ):
            raise ValueError("value not found verbatim in the chunk")
        return Candidate(
            fields={
                "address": to_checksum_address(address),
                "amount": amount,
                "unit": unit,
                "amount_wei": int(wei),
                "name": _clean_name(item.get("name")),
            },
            source=source,
            tainted=tainted,
            notes=tuple(notes),
        )

    @staticmethod
    def describe(c: Candidate) -> str:
        name = f' "{c.fields["name"]}"' if c.fields.get("name") else ""
        flag = ""
        if c.tainted:
            flag = " [check this document: " + ("; ".join(c.taint_reasons) or "it could not be fully verified") + "]"
        return f'{c.fields["address"]}  {c.fields["amount"]} {c.fields["unit"]}{name}  (from {c.source}){flag}'


__all__ = ["DocumentReader", "ADDRESS"]
