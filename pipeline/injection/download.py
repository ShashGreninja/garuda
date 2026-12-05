"""Make sure the pinned document model (D117) is in its folder (one time).

    uv run python -m pipeline.injection.download

The folder is pipeline/injection/models/injection_classifier/ (git-ignored), or
$INJECTION_MODEL_DIR. It holds three files from one pinned Hugging Face revision, as the web
model's folder does (web_download.py, D105): model_int8.onnx, tokenizer.json and
calibration.json. Each is checked against its SHA-256 below after download, and again whenever a
file is already there: a file that doesn't match is replaced, and a download that doesn't match
is deleted and refused. After this, doc_model.py runs offline.

MODEL, REVISION and SHA256 pin the released model; a release with no pins refuses to run, so
documents stay blocked (fail closed).

The repository is private (D108), so the download needs a Hugging Face token that can read it:
$HF_TOKEN_DOCS, else $HF_TOKEN or a saved `hf auth login`, else, in a terminal, one typed when asked (hidden input;
hf_token.py). The token is never printed, logged or saved.
"""
from __future__ import annotations

import argparse
import sys
from pathlib import Path

from . import web_download
from .hf_token import TokenSession, ask_token
from .model_dir import MODEL_DIR

# The release (D117): training/document_injection/train/upload.py on MVP_doc_injection uploads it
# and prints the commit to pin as REVISION.
MODEL = "goohhhhhhh/650"       # the private document model repository (D108, D117)
TOKEN_ENV = "HF_TOKEN_DOCS"    # this repo's own token variable (D108); HF_TOKEN is the fallback
SUBFOLDER = "release"
# The release commit on MODEL. D140 recalibrated the same model (per-level line thresholds), so only
# calibration.json changed: set REVISION to the commit upload.py prints once it is uploaded.
REVISION = "d3435df50ffd70e73dbb9ac3ba4f05b1d413641b"   # the D140 release (calibration only)
SHA256: dict[str, str] = {     # the two-headed document model (D117), per-level calibration (D140)
    "model_int8.onnx": "c950cc195428d7d2eca24829426abc8414f1bfe6e068ae25e27d2e38083c8c35",
    "tokenizer.json": "47834a7dbbb0c4324fe9569fe47955241594a9ee539c9e478755d6fbc51e5f46",
    "calibration.json": "8b8203d725a8f3dbaec76a012472639b38b51102b2b48836200ccba9d9446d2c",
}
NEEDED = web_download.NEEDED   # model_int8.onnx, tokenizer.json, calibration.json


def model_present(folder: Path = MODEL_DIR) -> bool:
    """Every pinned file is there and matches its SHA-256."""
    return web_download.model_ok(Path(folder), SHA256)


def ensure_model(folder: Path = MODEL_DIR, *, repo: str | None = None, revision: str | None = None,
                 sha256: dict[str, str] | None = None, download=None, token=None,
                 anonymous_first: bool = False) -> Path:
    """The model folder, downloading the pinned files first if any is missing or doesn't match.

    `token` is a callable that returns a Hugging Face token (or None), asked only if Hugging Face
    refuses the download without one; the default never asks."""
    repo = MODEL if repo is None else repo
    revision = REVISION if revision is None else revision
    sha256 = SHA256 if sha256 is None else sha256
    if not repo or not revision or set(sha256) != set(NEEDED):
        raise RuntimeError("the document model has not been released yet (no pinned revision in download.py)")
    if download is None:
        from huggingface_hub import hf_hub_download
        hub = TokenSession(repo, token, env=TOKEN_ENV, anonymous_first=anonymous_first)

        def download(name: str, dest: Path) -> Path:
            return hub.run(lambda tok: Path(hf_hub_download(repo, f"{SUBFOLDER}/{name}", revision=revision,
                                                            local_dir=dest, token=tok)))
    return web_download.ensure_model(Path(folder), repo=repo, revision=revision, sha256=sha256, download=download)


def main() -> int:
    parser = argparse.ArgumentParser(description="Download and verify the pinned document model.")
    parser.add_argument("--anonymous-first", action="store_true", help="send credentials only after access is denied")
    args = parser.parse_args()
    already = model_present()
    try:
        path = ensure_model(token=lambda: ask_token(MODEL), anonymous_first=args.anonymous_first)
    except RuntimeError as exc:
        print(exc, file=sys.stderr)
        return 1
    print(f"{MODEL}@{REVISION[:8]} {'already present' if already else 'downloaded'} -> {path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
