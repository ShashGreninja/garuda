"""Q-LLM chunking and merging: whole lines, repeated table headers, partial records joined in code."""
import pytest

from pipeline.interpreter.schema_types import SchemaSpec
from pipeline.qllm.extractor import Extractor, Row, chunk_lines, merge_records
from pipeline.tests.helpers import ScriptedGateway, records

pytestmark = pytest.mark.unit

A = "0x8888888888888888888888888888888888888888"
B = "0x9999999999999999999999999999999999999999"
ONE = SchemaSpec.model_validate({"fields": {"payee": {"type": "address"}, "amount": {"type": "eth_amount"},
                                            "due": {"type": "date", "required": False}}})
MANY = SchemaSpec.model_validate({"many": True, "fields": {"payee": {"type": "address"},
                                                           "amount": {"type": "eth_amount"}}})


def test_chunks_keep_whole_lines_and_overlap():
    lines = [f"line {i} " + "x" * 90 for i in range(200)]
    chunks = chunk_lines(lines, size=1000, overlap=200)
    assert len(chunks) > 10
    for c in chunks:
        assert all(ln in lines for ln in c.split("\n"))
    for a, b in zip(chunks, chunks[1:]):
        assert a.split("\n")[-1] in b.split("\n")   # neighbours share the boundary line


def test_a_table_continued_in_a_later_chunk_gets_its_header():
    header, sep = "| Name | Wallet | Amount |", "| --- | --- | --- |"
    rows = [f"| p{i} | {A} | 0.{i:02d} |" for i in range(60)]
    chunks = chunk_lines(["# Payouts", header, sep] + rows, size=800, overlap=100)
    assert len(chunks) > 2
    for c in chunks[1:]:
        first = c.split("\n")
        assert first[0] == header and first[1] == sep


def test_cut_prefers_a_heading():
    lines = ["a" * 50] * 10 + ["## Section two"] + ["b" * 50] * 3
    chunks = chunk_lines(lines, size=13 * 51, overlap=0)
    assert chunks[1].startswith("## Section two")


def test_partial_records_from_two_chunks_become_one():
    rows, problems = merge_records([Row({"payee": A, "amount": None, "due": None}, {"payee": (1,)}),
                                    Row({"payee": None, "amount": "0.5", "due": "2026-12-01"},
                                        {"amount": (90,), "due": (91,)})], ONE)
    assert rows == [{"payee": A, "amount": "0.5", "due": "2026-12-01"}] and not problems
    assert rows[0].sources == {"payee": (1,), "amount": (90,), "due": (91,)}


def test_conflicting_parts_are_not_combined():
    rows, problems = merge_records([Row({"payee": A, "amount": None, "due": None}),
                                    Row({"payee": B, "amount": None, "due": None}),
                                    Row({"payee": None, "amount": "0.5", "due": None})], ONE)
    assert rows == [] and any("disagree" in p for p in problems)


def test_overlap_duplicate_with_a_gap_merges_instead_of_doubling():
    rows, _ = merge_records([Row({"payee": A, "amount": "0.5", "due": None}),
                             Row({"payee": A, "amount": "0.5", "due": "2026-12-01"})], ONE)
    assert rows == [{"payee": A, "amount": "0.5", "due": "2026-12-01"}]


def test_many_keeps_different_rows_and_drops_incomplete_ones():
    rows, problems = merge_records([Row({"payee": A, "amount": "0.1"}), Row({"payee": B, "amount": "0.2"}),
                                    Row({"payee": None, "amount": "0.3"})], MANY)
    assert rows == [{"payee": A, "amount": "0.1"}, {"payee": B, "amount": "0.2"}]
    assert any("amount" not in p and "payee" in p for p in problems)


def test_invoice_split_across_chunks_is_read_end_to_end():
    top = [f"Pay to wallet: {A}"] + [f"Item {i}: services rendered " + "-" * 80 for i in range(120)]
    lines = [{"line": i + 1, "tag": "verified", "text": t} for i, t in enumerate(top + ["Total due: 0.5 ETH"])]
    text = "\n".join(ln["text"] for ln in lines)
    ex = Extractor(ScriptedGateway())
    n = len(ex.chunks(text, "inv", lines))
    assert n >= 2
    g = ScriptedGateway()
    g.push("qllm", records({"payee": A, "amount": None, "due": None}))
    for _ in range(n - 2):
        g.push("qllm", records())
    g.push("qllm", records({"payee": None, "amount": "0.5 ETH", "due": None}))
    [row] = Extractor(g).extract(text, "inv", ONE, frozenset(), lines)
    assert row == {"payee": A, "amount": "0.5", "due": None}
    assert row.sources["payee"] == (1,) and row.sources["amount"] == (len(lines),)
