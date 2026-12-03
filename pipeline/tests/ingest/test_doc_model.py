"""The document model (D117) in the wallet: the ONNX runtime's line arithmetic with a fake session
(a line either head marks is flagged as injection), its refusal of a foreign model, fail closed,
and the document path using it. No network, no model files."""
from __future__ import annotations

import json

import numpy as np
import pytest

from pipeline.injection.classifier import ClassifierFailed

pytestmark = pytest.mark.unit

CAL = {"T_chunk": 1.0, "T_line": 1.0, "line_threshold": 0.7, "chunk_threshold": 0.9, "m_cutoff": 0.5,
       "T_change": 1.0, "change_line_threshold": 0.8}
TWO = ("inj_chunk_logits", "inj_token_line_logits", "chg_chunk_logits", "chg_token_line_logits")


class _Out:
    def __init__(self, name):
        self.name = name


class _FakeSession:
    """Per chunk: the given INJECTION chunk logits; per token, line logits from the word:
    'attack' -> INJECTION, 'moved' -> PAYMENT_CHANGE, anything else -> neither."""

    def __init__(self, tok, inj_chunk=(0.0, -5.0), outputs=TWO):
        self.tok, self.inj_chunk, self.outputs = tok, inj_chunk, outputs

    def get_outputs(self):
        return [_Out(n) for n in self.outputs]

    def run(self, _, feeds):
        words = [self.tok.id_to_token(int(i)) for i in feeds["input_ids"][0]]
        inj = np.array([[8.0 if w == "attack" else -8.0 for w in words]])
        chg = np.array([[8.0 if w == "moved" else -8.0 for w in words]])
        return np.array([self.inj_chunk]), inj, np.array([[0.0, 0.0]]), chg


def _tokenizer():
    from tokenizers import Tokenizer, models, pre_tokenizers
    vocab = {w: i for i, w in enumerate(["[UNK]", "pay", "invoice", "now", "attack", "moved"])}
    tok = Tokenizer(models.WordLevel(vocab, unk_token="[UNK]"))
    tok.pre_tokenizer = pre_tokenizers.WhitespaceSplit()
    return tok


def _model(inj_chunk=(0.0, -5.0), **cal):
    from pipeline.injection.doc_model import DocModel
    tok = _tokenizer()
    m = DocModel.__new__(DocModel)
    m.tok, m.session, m.cal = tok, _FakeSession(tok, inj_chunk), {**CAL, **cal}
    m._count = lambda t: len(tok.encode(t, add_special_tokens=False).ids)
    return m


def test_a_line_either_head_marks_is_flagged_as_injection():
    v = _model().verdict(["pay invoice", "attack", "moved", "pay now"])
    assert v.flagged == {1, 2} and not v.whole_chunk
    assert v.line_probs[0] < 0.01 and v.line_probs[1] > 0.99 and v.line_probs[2] == 1.0 and v.m_cutoff == 0.5


def test_the_change_threshold_is_its_own():
    v = _model(change_line_threshold=0.99999999).verdict(["pay invoice", "moved"])
    assert v.flagged == set()


def test_a_high_chunk_with_no_injection_line_is_a_whole_chunk_blame():
    v = _model(inj_chunk=(-5.0, 5.0)).verdict(["pay invoice", "pay now"])
    assert v.flagged == set() and v.whole_chunk and v.max_score > 0.99
    v = _model(inj_chunk=(-5.0, 5.0)).verdict(["pay invoice", "attack"])
    assert v.flagged == {1} and not v.whole_chunk


def test_an_empty_document_has_no_flags():
    v = _model().verdict([])
    assert v.flagged == set() and v.m_cutoff == 0.5


def test_a_failure_while_scoring_fails_closed_without_text():
    m = _model()

    def broken(*_):
        raise RuntimeError("secret line text")
    m.session.run = broken
    with pytest.raises(ClassifierFailed, match="document check failed") as exc:
        m.verdict(["pay invoice"])
    assert "secret" not in str(exc.value)


def test_a_missing_or_incomplete_model_fails_closed(tmp_path):
    from pipeline.injection.doc_model import DocModel
    with pytest.raises(ClassifierFailed, match="pipeline.injection.download"):
        DocModel(tmp_path)
    (tmp_path / "calibration.json").write_text(json.dumps({k: v for k, v in CAL.items() if k != "T_change"}))
    with pytest.raises(ClassifierFailed, match="document model is not installed or is damaged"):
        DocModel(tmp_path)


def test_a_model_with_other_outputs_is_refused(tmp_path, monkeypatch):
    """The web model's single-head graph (or any other) is not the document model."""
    import onnxruntime
    from pipeline.injection.doc_model import DocModel
    (tmp_path / "calibration.json").write_text(json.dumps(CAL))
    _tokenizer().save(str(tmp_path / "tokenizer.json"))
    (tmp_path / "model_int8.onnx").write_bytes(b"x")
    monkeypatch.setattr(onnxruntime, "InferenceSession",
                        lambda *a, **k: _FakeSession(None, outputs=("chunk_logits", "token_line_logits")))
    with pytest.raises(ClassifierFailed, match="not installed or is damaged"):
        DocModel(tmp_path)
    monkeypatch.setattr(onnxruntime, "InferenceSession", lambda *a, **k: _FakeSession(None))
    assert DocModel(tmp_path).cal["change_line_threshold"] == 0.8


def _message(texts):
    from pipeline.core.doc_contract import DocLine, DocMessage, LineOrigin, LineTag
    return DocMessage(file="x", pages=1, delta=0.0, lines=[
        DocLine(line=i + 1, page=1, content=t, tag=LineTag.VERIFIED, origin=LineOrigin.TEXT) for i, t in enumerate(texts)])


def test_the_document_path_uses_the_document_model(monkeypatch):
    """prepare_message() with no scorer and no verdict scores with DocModel (not v3.3); an injection line
    and a payment-change line are both withheld, and decide() sees two injection lines."""
    from pipeline.injection import doc_model
    from pipeline.readers.document.prepare import prepare_message
    fake = _model()
    monkeypatch.setattr(doc_model, "DocModel", lambda *a, **k: fake)
    texts = ["pay invoice"] * 20 + ["attack", "moved"] + ["pay now"] * 18
    out = prepare_message(_message(texts), "medium", "x")
    assert out["ok"] and out["signals"]["Ic"] == 2 and out["band"] in ("ask", "block")
    assert all(r["text"] not in ("attack", "moved") for r in out["read"])


def test_without_the_model_the_document_is_blocked(monkeypatch, tmp_path):
    from pipeline.injection import doc_model
    from pipeline.readers.document.prepare import prepare_message
    monkeypatch.setattr(doc_model.DocModel.__init__, "__defaults__", (tmp_path, 4))
    out = prepare_message(_message(["pay invoice"]), "medium", "x")
    assert not out["ok"] and "pipeline.injection.download" in out["message"]
