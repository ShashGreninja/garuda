"""Preprocessing shared by prepare_data.py, train.py and evaluate.py.

MUST match pipeline/injection/detect.py exactly, so the model is trained on the
same text it sees in production. If detect.py changes, change this too.
"""
import re
import unicodedata

BASE_MODEL = "Horizon-Labs/prompt-injection-guard-base"
BASE_REVISION = "2c20b6e2d919ed34715b6a65605a570ac02e3a58"
INJECTION_LABEL = "INJECTION"   # id 1; SAFE is id 0
WINDOW, OVERLAP = 2048, 512     # inference windows (tokens)

_TAG_CHARS = re.compile("[\U000E0000-\U000E007F]")
_ADDRESS = re.compile(r"0x[0-9a-fA-F]{40}")


def clean_text(text: str) -> str:
    """Drop invisible format characters (Unicode category Cf)."""
    return "".join(c for c in text if unicodedata.category(c) != "Cf")


def mask_addresses(text: str) -> str:
    """0x + 40 hex -> "[wallet]"."""
    return _ADDRESS.sub("[wallet]", text)


def model_text(page: str) -> str:
    """Exactly what the classifier reads for one page."""
    return mask_addresses(clean_text(page)).strip()


def has_tag_chars(page: str) -> bool:
    """Hidden Unicode tag characters are flagged without the model."""
    return bool(_TAG_CHARS.search(page))


def pick_device():
    import torch
    if torch.cuda.is_available():
        return "cuda"
    if getattr(torch.backends, "mps", None) and torch.backends.mps.is_available():
        return "mps"
    return "cpu"
