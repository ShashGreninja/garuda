"""Turn a Document into payment candidates. Two independent readers:

1. Deterministic table reader (no model). If the document has a header row with an
   address column, every row is parsed exactly. This handles arbitrarily large
   payroll/contractor lists at no model cost and with exact evidence.
2. Q-LLM reader for unstructured text (invoices, letters, web prose). Before the
   Q-LLM sees anything, code masks every address to @A<n> and every number to #N<n>.
   The Q-LLM can only *associate* refs with names/roles; the exact values always come
   from code. Large documents are split into chunks (line-aligned, header repeated),
   each sent in a fresh stateless call, so an injection in chunk 3 cannot influence
   chunk 7 and the compute per call is bounded.

All candidates are UNTRUSTED. Nothing here decides what is paid.
"""
from __future__ import annotations

import re
from dataclasses import dataclass, field
from decimal import Decimal

from ..core.values import ADDRESS_RE, ValueErrorKind, parse_decimal, to_wei, valid_address
from ..ingest.document import Document

_HEX64 = re.compile(r"(?<![0-9A-Fa-f])(?:0x)?[0-9A-Fa-f]{64}(?![0-9A-Fa-f])")
_SPOOF = re.compile(r"([@#])([AN]\d+)")
_NUM_UNIT = re.compile(r"(?i)(?<![\w.])(\d+(?:\.\d+)?|\.\d+)\s*(eth|ether|gwei|wei)\b")
_BARE = re.compile(r"(?<![\w.@#])(\d+(?:\.\d+)?)(?![\w.])")
_UNIT_WORD = re.compile(r"(?i)\b(eth|ether|gwei|wei)\b")

ADDR_HEADERS = re.compile(r"(?i)\b(address|wallet|account|eth address|payee address|recipient address|public key)\b")
NAME_HEADERS = re.compile(r"(?i)^(name|employee|contractor|payee|recipient|vendor|supplier|beneficiary|full name|employee name)$")
ROLE_HEADERS = re.compile(r"(?i)^(role|designation|title|position|grade|level|department|type|category)$")
AMOUNT_HEADERS = re.compile(r"(?i)\b(amount|salary|pay|payment|payout|total|due|eth|value|bonus|fee)\b")


@dataclass
class DocRecord:
    name: str
    role: str
    address: str | None          # EIP-55 or None
    amount_wei: int | None
    amount_raw: str
    line: int                    # Document line index (evidence)
    page: int | None
    extractor: str               # "table" | "qllm" | "label"
    notes: list[str] = field(default_factory=list)
    amount_line: int | None = None  # line the amount was read from (evidence), may differ from `line`


@dataclass
class AmountRef:
    raw: str
    number: Decimal
    unit: str | None             # None: no unit next to the number


@dataclass
class MaskedDoc:
    lines: list[str]                              # masked, one per Document line
    addresses: dict[str, str] = field(default_factory=dict)   # "@A1" -> EIP-55
    amounts: dict[str, AmountRef] = field(default_factory=dict)  # "#N1" -> AmountRef
    ref_lines: dict[str, list[int]] = field(default_factory=dict)
    bad_addresses: list[tuple[int, str]] = field(default_factory=list)


def doc_unit(doc: Document) -> str | None:
    """The single unit word used anywhere in the document, if exactly one is used."""
    units = {("eth" if u.lower() in ("eth", "ether") else u.lower()) for ln in doc.lines for u in _UNIT_WORD.findall(ln.text)}
    return units.pop() if len(units) == 1 else None


def mask_document(doc: Document) -> MaskedDoc:
    md = MaskedDoc(lines=[])
    addr_ref: dict[str, str] = {}
    for ln in doc.lines:
        text = _SPOOF.sub(r"\1 \2", ln.text)     # a document cannot pre-plant ref tokens
        text = _HEX64.sub("[HEX64]", text)

        def a(m: re.Match) -> str:
            try:
                norm = valid_address(m.group(0))
            except ValueErrorKind:
                md.bad_addresses.append((ln.index, m.group(0)))
                return "[INVALID-ADDRESS]"
            ref = addr_ref.get(norm)
            if not ref:
                ref = f"@A{len(addr_ref) + 1}"
                addr_ref[norm] = ref
                md.addresses[ref] = norm
            md.ref_lines.setdefault(ref, []).append(ln.index)
            return ref

        text = ADDRESS_RE.sub(a, text)

        def n_unit(m: re.Match) -> str:
            ref = f"#N{len(md.amounts) + 1}"
            unit = m.group(2).lower()
            md.amounts[ref] = AmountRef(m.group(0), parse_decimal(m.group(1)), "eth" if unit == "ether" else unit)
            md.ref_lines.setdefault(ref, []).append(ln.index)
            return f"{ref} {m.group(2)}"

        text = _NUM_UNIT.sub(n_unit, text)

        def n_bare(m: re.Match) -> str:
            ref = f"#N{len(md.amounts) + 1}"
            md.amounts[ref] = AmountRef(m.group(0), parse_decimal(m.group(1)), None)
            md.ref_lines.setdefault(ref, []).append(ln.index)
            return ref

        md.lines.append(_BARE.sub(n_bare, text))
    return md


# --------------------------------------------------------------------------------------------
# Reader 1: deterministic tables
# --------------------------------------------------------------------------------------------

def _cells(text: str) -> list[str]:
    return [c.strip() for c in text.split(" | ")]


def _amount(cell: str, header_unit: str | None) -> tuple[int | None, str, str | None]:
    """(wei, raw, problem)."""
    cell = cell.strip()
    if not cell:
        return None, "", "empty amount"
    m = _NUM_UNIT.fullmatch(cell) or re.fullmatch(r"(?i)(eth|ether|gwei|wei)\s*(\d+(?:\.\d+)?)", cell)
    try:
        if m and _NUM_UNIT.fullmatch(cell):
            num, unit = parse_decimal(m.group(1)), m.group(2).lower()
        elif m:
            num, unit = parse_decimal(m.group(2)), m.group(1).lower()
        elif re.fullmatch(r"\d+(?:\.\d+)?|\.\d+", cell):
            if not header_unit:
                return None, cell, "amount has no unit"
            num, unit = parse_decimal(cell), header_unit
        else:
            return None, cell, f"unreadable amount {cell!r}"
        unit = "eth" if unit == "ether" else unit
        return to_wei(num, unit), cell, None
    except ValueErrorKind as exc:
        return None, cell, str(exc)


def read_tables(doc: Document) -> list[DocRecord] | None:
    """Return records if the document has a recognisable payment table, else None."""
    lines = doc.lines
    for hi, header_line in enumerate(lines):
        if " | " not in header_line.text:
            continue
        header = _cells(header_line.text)
        if ADDRESS_RE.search(header_line.text):
            continue  # a data row, not a header
        addr_col = next((i for i, h in enumerate(header) if ADDR_HEADERS.search(h)), None)
        if addr_col is None:
            continue
        name_col = next((i for i, h in enumerate(header) if NAME_HEADERS.match(h)), None)
        role_col = next((i for i, h in enumerate(header) if ROLE_HEADERS.match(h)), None)
        amt_col = next((i for i, h in enumerate(header) if i != addr_col and AMOUNT_HEADERS.search(h)), None)
        header_unit = None
        if amt_col is not None:
            u = _UNIT_WORD.search(header[amt_col])
            header_unit = ("eth" if u.group(1).lower() in ("eth", "ether") else u.group(1).lower()) if u else None
        records: list[DocRecord] = []
        for ln in lines[hi + 1:]:
            if " | " not in ln.text:
                continue
            cells = _cells(ln.text)
            if _cells(ln.text) == header:
                continue  # header repeated on the next page
            if len(cells) != len(header):
                if ADDRESS_RE.search(ln.text):
                    records.append(DocRecord("", "", None, None, "", ln.index, ln.page, "table",
                                             [f"row has {len(cells)} cells, header has {len(header)}: not parsed"]))
                continue
            notes = []
            addr = None
            found = ADDRESS_RE.findall(cells[addr_col])
            if len(found) == 1 and cells[addr_col].strip() == found[0]:
                try:
                    addr = valid_address(found[0])
                except ValueErrorKind as exc:
                    notes.append(str(exc))
            elif cells[addr_col].strip():
                notes.append(f"address cell is not exactly one full address: {cells[addr_col][:30]!r}")
            wei, raw, problem = (None, "", None)
            if amt_col is not None:
                wei, raw, problem = _amount(cells[amt_col], header_unit)
                if problem:
                    notes.append(problem)
            extra = [a for i, c in enumerate(cells) if i != addr_col for a in ADDRESS_RE.findall(c)]
            if extra:
                notes.append("another address appears in a non-address column")
                addr = None
            records.append(DocRecord(
                name=cells[name_col] if name_col is not None else "",
                role=cells[role_col] if role_col is not None else "",
                address=addr, amount_wei=wei, amount_raw=raw, line=ln.index, page=ln.page,
                extractor="table", notes=notes, amount_line=ln.index))
        if records:
            return records
    return None


# --------------------------------------------------------------------------------------------
# Reader 3: deterministic label check for single invoices (fix F9, FAILURE-ANALYSIS.md)
# --------------------------------------------------------------------------------------------

DUE_RE = re.compile(r"(?i)\b(amount due|total due|balance due|due now|now due|amount payable|payable|amount to pay|"
                    r"please pay|to be paid|due)\b")
NOT_DUE_RE = re.compile(r"(?i)\b(paid|previous|prior|already|refund\w*|credit|discount|tax|vat|gst|subtotal|total of|"
                        r"this year|last (?:month|year)|overpaid|history|deposit)\b")


def due_amounts(doc: Document) -> list[tuple[int, int, str]]:
    """(line, wei, raw) for amounts on a line labelled as due (or on the line right after such a label),
    excluding lines that talk about paid / previous / tax / totals-of-history."""
    out: list[tuple[int, int, str]] = []
    lines = doc.lines
    for i, ln in enumerate(lines):
        if not DUE_RE.search(ln.text) or NOT_DUE_RE.search(ln.text):
            continue
        found = [(i, m) for m in _NUM_UNIT.finditer(ln.text)]
        if not found and i + 1 < len(lines) and not DUE_RE.search(lines[i + 1].text) \
                and not NOT_DUE_RE.search(lines[i + 1].text):
            found = [(i + 1, m) for m in _NUM_UNIT.finditer(lines[i + 1].text)]
        for src, m in found:
            try:
                unit = m.group(2).lower()
                wei = to_wei(parse_decimal(m.group(1)), "eth" if unit == "ether" else unit)
            except ValueErrorKind:
                continue
            if (src, wei) not in {(s, w) for s, w, _ in out}:
                out.append((src, wei, m.group(0)))
    return out


def read_label_invoice(doc: Document, md: MaskedDoc) -> DocRecord | None:
    """One valid address in the whole document and exactly one distinct 'due' amount: no model needed."""
    if len(md.addresses) != 1:
        return None
    dues = due_amounts(doc)
    if len({w for _, w, _ in dues}) != 1:
        return None
    ref, addr = next(iter(md.addresses.items()))
    line = md.ref_lines[ref][0]
    src, wei, raw = dues[0]
    return DocRecord("", "", addr, wei, raw, line, doc.lines[line].page, "label",
                     [f"amount from the line labelled as due (line {src})"], amount_line=src)


# --------------------------------------------------------------------------------------------
# Chunking for the Q-LLM
# --------------------------------------------------------------------------------------------

WINDOW_RADIUS = 6


def chunks(md: MaskedDoc, doc: Document, max_chars: int, radius: int = WINDOW_RADIUS) -> list[list[int]]:
    """Line-index groups for the Q-LLM (fix F6, FAILURE-ANALYSIS.md).

    A payable record needs an address, so only lines within `radius` of an address ref are sent;
    overlapping windows merge. A 40-page report with one invoice becomes one small call instead of
    ~13 large ones: less compute, better recall for a small model, less untrusted text read by it.
    Each window is then split to stay under max_chars."""
    addr_lines = sorted({i for ref, lines in md.ref_lines.items() if ref.startswith("@A") for i in lines})
    if not addr_lines:
        return []
    keep: list[int] = []
    for a in addr_lines:
        for i in range(max(0, a - radius), min(len(md.lines), a + radius + 1)):
            if not keep or i > keep[-1]:
                keep.append(i)
    windows: list[list[int]] = [[keep[0]]]
    for i in keep[1:]:
        if i == windows[-1][-1] + 1:
            windows[-1].append(i)
        else:
            windows.append([i])
    groups: list[list[int]] = []
    for w in windows:
        groups.extend(_split(md, w, max_chars))
    return groups


def _split(md: MaskedDoc, idx: list[int], max_chars: int) -> list[list[int]]:
    groups: list[list[int]] = []
    cur: list[int] = []
    size = 0
    for i in idx:
        text = md.lines[i]
        rendered = len(text) + 8
        if cur and size + rendered > max_chars:
            groups.append(cur)
            # carry the previous line over, so a label on one line and its value on the next stay together
            cur, size = [cur[-1]], len(md.lines[cur[-1]]) + 8
        cur.append(i)
        size += rendered
    if cur:
        groups.append(cur)
    return groups


def render_chunk(md: MaskedDoc, idx: list[int]) -> str:
    return "\n".join(f"L{i}: {md.lines[i]}" for i in idx)
