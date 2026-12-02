"""The document model (D116): its PAYMENT_CHANGE output in decide(), the report, the question, and
the ONNX runtime's line arithmetic (a fake session, no model). No network, no model files."""
from __future__ import annotations

import json

import numpy as np
import pytest

from pipeline.core.doc_contract import DocLine, DocMessage, LineOrigin, LineTag
from pipeline.injection.classifier import ClassifierFailed
from pipeline.orchestrator.session import ASK_CHANGE, ask_text
from pipeline.readers.document.decide import decide, report_text

pytestmark = pytest.mark.unit


def msg(n, tags=None):
    tags = tags or ["verified"] * n
    return DocMessage(file="x", pages=1, delta=0.0, lines=[
        DocLine(line=i + 1, page=1, content=f"line {i}", tag=LineTag(t), origin=LineOrigin.TEXT)
        for i, t in enumerate(tags)])


@pytest.mark.parametrize("level,band", [("easy", "report"), ("medium", "ask"), ("hard", "ask")])
def test_a_payment_change_asks_on_medium_and_hard_and_reports_on_easy(level, band):
    d = decide(msg(30), set(), 0.0, False, level, change={4})
    assert d.band == band and d.signals.C == 1 and d.signals.terms["c*[C>=1]"] == 0.5
    assert d.changes == [{"line": 5, "page": 1, "text": "line 4"}]
    assert any(r["text"] == "line 4" for r in d.read)          # the line stays readable
    assert "PAYMENT ADDRESS CHANGE" in report_text(d, "x") and "payment address" in d.reasons[-1]


def test_no_change_leaves_the_decision_as_before():
    assert decide(msg(30), set(), 0.0, False, "medium").band == "proceed"
    assert decide(msg(30), set(), 0.0, False, "medium", change=set()).signals.C == 0


def test_a_change_line_that_is_withheld_does_not_count():
    d = decide(msg(30, ["white_text"] + ["verified"] * 29), set(), 0.0, False, "medium", change={0})
    assert d.signals.C == 0 and d.changes == []                # white text is not read on medium
    d = decide(msg(30), {0}, 1.0, False, "medium", change={0})
    assert d.signals.C == 0 and d.band == "ask"                # an injection line is never a change


def test_the_question_names_the_change_or_falls_back_to_injection():
    alone = decide(msg(30), set(), 0.0, False, "medium", change={4}).as_dict()
    assert ask_text(alone, "document") == ASK_CHANGE.format(what="document")
    both = decide(msg(30), {9}, 1.0, False, "medium", change={4}).as_dict()
    text = ask_text(both, "document")
    assert "prompt injection" in text and "payment address changed" in text
    none = decide(msg(30), {9}, 1.0, False, "medium").as_dict()
    assert "payment address" not in ask_text(none, "document")


# ---- the ONNX runtime, with a fake session --------------------------------------------------------
class _FakeSession:
    """Per chunk: the given INJECTION chunk logits; per token, line logits from the word:
    'attack' -> injection, 'moved' -> change, 'both' -> both, anything else -> neither."""

    def __init__(self, tok, inj_chunk=(0.0, -5.0)):
        self.tok, self.inj_chunk = tok, inj_chunk

    def run(self, _, feeds):
        ids = feeds["input_ids"][0]
        words = [self.tok.id_to_token(int(i)) for i in ids]
        inj = np.array([[8.0 if w in ("attack", "both") else -8.0 for w in words]])
        chg = np.array([[8.0 if w in ("moved", "both") else -8.0 for w in words]])
        return np.array([self.inj_chunk]), inj, np.array([[0.0, 0.0]]), chg


def _model(inj_chunk=(0.0, -5.0)):
    from tokenizers import Tokenizer, models, pre_tokenizers
    from pipeline.injection.doc_model import DocModel
    vocab = {w: i for i, w in enumerate(["[UNK]", "pay", "invoice", "attack", "moved", "both"])}
    tok = Tokenizer(models.WordLevel(vocab, unk_token="[UNK]"))
    tok.pre_tokenizer = pre_tokenizers.WhitespaceSplit()
    m = DocModel.__new__(DocModel)
    m.tok, m.session = tok, _FakeSession(tok, inj_chunk)
    m.cal = {"T_chunk": 1.0, "T_line": 1.0, "line_threshold": 0.7, "chunk_threshold": 0.9, "m_cutoff": 0.5,
             "T_change": 1.0, "change_line_threshold": 0.8}
    m._count = lambda t: len(tok.encode(t, add_special_tokens=False).ids)
    return m


def test_lines_are_flagged_and_marked_as_change_separately():
    v = _model().verdict(["pay invoice", "attack", "moved", "both"])
    assert v.flagged == {1, 3} and v.change == {2}             # a flagged line is never also a change
    assert v.line_probs[0] < 0.01 and v.change_probs[2] > 0.99 and not v.whole_chunk


def test_a_high_chunk_with_no_line_is_a_whole_chunk_blame():
    v = _model(inj_chunk=(-5.0, 5.0)).verdict(["pay invoice", "pay now"])
    assert v.flagged == set() and v.whole_chunk and v.max_score > 0.99


def test_a_missing_or_foreign_model_fails_closed(tmp_path):
    from pipeline.injection.doc_model import DocModel
    with pytest.raises(ClassifierFailed, match="pipeline.injection.download"):
        DocModel(tmp_path)
    (tmp_path / "calibration.json").write_text(json.dumps({"T_chunk": 1.0}))
    with pytest.raises(ClassifierFailed, match="not installed or is damaged"):
        DocModel(tmp_path)
