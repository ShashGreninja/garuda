"""Which injection classifier runs, and the settings that belong to it (DECISIONS D35).

The model, in order:

1. INJECTION_MODEL: a Hugging Face Hub id or a local folder.
2. models/injection/ in this checkout: the team's fine-tuned model, copied from
   the shared package or installed by the configured downloader (FINE_TUNED_*). The
   folder is gitignored; weights are never committed.
3. The pinned base model (Horizon-Labs/prompt-injection-guard-base).

A fine-tuned model is a folder with the training package's training_meta.json. It was
evaluated with its own settings, so they become the defaults:

    setting                 base model    fine-tuned model
    INJECTION_THRESHOLD     0.3           0.5
    INJECTION_RULE          1 (on)        0 (off)
    INJECTION_MASK          exact         training_meta.json "mask_mode" (ocr)
    INJECTION_BLOCK_AT      0.60          0.58

An environment variable still wins over either column. Before a fine-tuned model is
loaded, its weights are checked against training_meta.json "weights_sha256"
(weights_ok); a mismatch fails closed like a missing model.

This module reads only INJECTION_MODEL / INJECTION_MODEL_REVISION and the model folder.
detect.py and score.py read the other variables, with these defaults.
"""
from __future__ import annotations

import hashlib
import json
import os
from dataclasses import dataclass
from pathlib import Path

BASE_MODEL = "Horizon-Labs/prompt-injection-guard-base"
# Pinned commit, so a changed upstream model cannot slip in silently.
BASE_REVISION = "2c20b6e2d919ed34715b6a65605a570ac02e3a58"
LOCAL_DIR = Path(__file__).resolve().parents[2] / "models" / "injection"
META = "training_meta.json"
WEIGHTS = "model.safetensors"

# The team's fine-tuned weights hash (D35). Copy the complete package into LOCAL_DIR,
# or configure a Hugging Face repo and immutable revision for the downloader (D36).
# INJECTION_FT_* selects the approved hosted artifact without editing this file.
FINE_TUNED_REPO = os.environ.get("INJECTION_FT_REPO") or ""
FINE_TUNED_REVISION = os.environ.get("INJECTION_FT_REVISION") or ""
FINE_TUNED_SHA256 = os.environ.get("INJECTION_FT_SHA256") or (
    "a7bb1f88856d6691cf2626ffba0bb904be1606718b70b576cb87651d5dd64dd8")   # v3.3, float16 storage


@dataclass(frozen=True)
class Profile:
    model: str              # Hub id or folder
    revision: str | None    # Hub commit; None for a folder
    fine_tuned: bool        # folder with training_meta.json
    threshold: float
    use_rule: bool
    mask: str               # "exact" or "ocr"
    block_at: float

    def describe(self) -> str:
        """For logs: no document text, and only the folder's name."""
        name = Path(self.model).name if self.fine_tuned else self.model
        kind = "fine-tuned" if self.fine_tuned else "base"
        return (f"{kind} model {name}: threshold {self.threshold}, rule {'on' if self.use_rule else 'off'}, "
                f"mask {self.mask}, block at {self.block_at}")


BASE = dict(threshold=0.3, use_rule=True, mask="exact", block_at=0.60)
FINE_TUNED = dict(threshold=0.5, use_rule=False, block_at=0.58)


def read_meta(model: str) -> dict | None:
    """training_meta.json of a model folder; None for a Hub id or a folder without one."""
    path = Path(model) / META
    if not path.is_file():
        return None
    try:
        meta = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return meta if isinstance(meta, dict) else None


def resolve(env: dict | None = None) -> Profile:
    env = os.environ if env is None else env
    model = (env.get("INJECTION_MODEL") or "").strip()
    if not model and (LOCAL_DIR / "config.json").is_file():
        model = str(LOCAL_DIR)
    model = model or BASE_MODEL
    revision = (env.get("INJECTION_MODEL_REVISION") or "").strip() or None
    meta = read_meta(model)
    if meta is not None:
        mask = "ocr" if meta.get("mask_mode") == "ocr" else "exact"
        return Profile(model, revision, True, mask=mask, **FINE_TUNED)
    if revision is None and model == BASE_MODEL:
        revision = BASE_REVISION
    return Profile(model, revision, False, **BASE)


def weights_sha256(folder: str | Path) -> str:
    h = hashlib.sha256()
    with open(Path(folder) / WEIGHTS, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def weights_ok(model: str | Path) -> bool:
    """True unless the folder's training_meta.json names a weights hash that doesn't match."""
    want = (read_meta(str(model)) or {}).get("weights_sha256")
    return not want or weights_sha256(model) == want
