"""Which injection model runs and with which defaults (pipeline/injection/profile.py, DECISIONS D35)."""
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

from pipeline.injection import detect, profile
from pipeline.injection.profile import BASE_MODEL, BASE_REVISION, resolve, weights_ok

ROOT = Path(__file__).resolve().parents[3]


def fine_tuned(folder: Path, weights: bytes = b"weights", sha: str | None = "auto") -> Path:
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "config.json").write_text("{}", encoding="utf-8")
    (folder / "model.safetensors").write_bytes(weights)
    meta = {"mask_mode": "ocr"}
    if sha:
        meta["weights_sha256"] = hashlib.sha256(weights).hexdigest() if sha == "auto" else sha
    (folder / "training_meta.json").write_text(json.dumps(meta), encoding="utf-8")
    return folder


def test_without_a_local_model_the_pinned_base_model_runs(monkeypatch, tmp_path):
    monkeypatch.setattr(profile, "LOCAL_DIR", tmp_path / "missing")
    p = resolve({})
    assert (p.model, p.revision, p.fine_tuned) == (BASE_MODEL, BASE_REVISION, False)
    assert (p.threshold, p.use_rule, p.mask, p.block_at) == (0.3, True, "exact", 0.60)


def test_a_model_in_models_injection_is_used_with_its_own_defaults(monkeypatch, tmp_path):
    local = fine_tuned(tmp_path / "injection")
    monkeypatch.setattr(profile, "LOCAL_DIR", local)
    p = resolve({})
    assert (p.model, p.revision, p.fine_tuned) == (str(local), None, True)
    assert (p.threshold, p.use_rule, p.mask, p.block_at) == (0.5, False, "ocr", 0.58)


def test_injection_model_wins_over_the_local_folder(monkeypatch, tmp_path):
    monkeypatch.setattr(profile, "LOCAL_DIR", fine_tuned(tmp_path / "injection"))
    p = resolve({"INJECTION_MODEL": BASE_MODEL})
    assert (p.model, p.revision, p.fine_tuned, p.use_rule) == (BASE_MODEL, BASE_REVISION, False, True)


def test_a_folder_without_training_meta_keeps_the_safe_base_defaults(monkeypatch, tmp_path):
    (tmp_path / "config.json").write_text("{}", encoding="utf-8")
    p = resolve({"INJECTION_MODEL": str(tmp_path)})
    assert not p.fine_tuned and p.use_rule and p.threshold == 0.3 and p.revision is None


def test_an_unreadable_training_meta_is_not_trusted(tmp_path):
    (tmp_path / "training_meta.json").write_text("{not json", encoding="utf-8")
    assert not resolve({"INJECTION_MODEL": str(tmp_path)}).fine_tuned


def test_weights_are_checked_against_training_meta(tmp_path):
    assert weights_ok(str(fine_tuned(tmp_path / "good")))
    assert not weights_ok(str(fine_tuned(tmp_path / "bad", sha="0" * 64)))
    assert weights_ok(str(fine_tuned(tmp_path / "no-hash", sha=None)))   # nothing recorded, nothing to compare
    assert weights_ok(BASE_MODEL)                                        # Hub model: pinned by revision instead


def test_changed_weights_fail_closed(tmp_path):
    folder = fine_tuned(tmp_path / "tampered", sha="0" * 64)
    with pytest.raises(ValueError, match="do not match"):
        detect._TransformerClassifier(str(folder), None)


def test_detect_uses_the_resolved_profile():
    p = resolve()
    assert (detect.MODEL, detect.REVISION) == (p.model, p.revision)
    env = os.environ
    if not env.get("INJECTION_THRESHOLD"):
        assert detect.THRESHOLD == p.threshold
    if not env.get("INJECTION_RULE"):
        assert detect.USE_RULE == p.use_rule
    if not env.get("INJECTION_MASK"):
        assert detect.MASK == p.mask


@pytest.mark.parametrize("env, want", [
    ({}, "0.5 False ocr 0.58"),
    ({"INJECTION_RULE": "1", "INJECTION_THRESHOLD": "0.3", "INJECTION_MASK": "exact", "INJECTION_BLOCK_AT": "0.6"},
     "0.3 True exact 0.6"),
])
def test_environment_variables_still_win_for_a_fine_tuned_model(tmp_path, env, want):
    folder = fine_tuned(tmp_path / "ft")
    clean = {k: v for k, v in os.environ.items() if not k.startswith("INJECTION_")}
    code = ("from pipeline.injection import detect, score; "
            "print(detect.THRESHOLD, detect.USE_RULE, detect.MASK, score.BLOCK_AT)")
    out = subprocess.run([sys.executable, "-c", code], cwd=ROOT, capture_output=True, text=True, check=True,
                         env={**clean, "INJECTION_MODEL": str(folder), **env})
    assert out.stdout.split() == want.split()


def test_a_float16_model_runs_in_float32():
    pytest.importorskip("torch")
    p = resolve()
    if not p.fine_tuned:
        pytest.skip("no fine-tuned model installed")
    clf = detect.default_classifier()
    assert next(clf.model.parameters()).dtype.is_floating_point
    assert str(next(clf.model.parameters()).dtype) == "torch.float32"
