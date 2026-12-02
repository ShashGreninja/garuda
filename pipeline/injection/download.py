"""Make sure the pinned injection classifier is in the repo's model folder (one time).

    uv run python -m pipeline.injection.download

Copied from branch f010102_ocr_injection. The model lives in
pipeline/injection/models/injection_classifier/ (git-ignored). If the
folder already has every needed file, nothing is downloaded. Otherwise the pinned
revision is downloaded from Hugging Face into that folder. After this, classifier.py
runs offline: it loads only from the folder. INJECTION_MODEL_DIR overrides the folder.

The repository is private (D98), so the download needs a Hugging Face token that can read it:
$HF_TOKEN_DOCS, else $HF_TOKEN or a saved `hf auth login`, else, in a terminal, one typed when asked (hidden input;
hf_token.py). The token is never printed, logged or saved.
"""
from __future__ import annotations

import sys
from pathlib import Path

from .hf_token import TokenSession, ask_token
from .model_dir import MODEL_DIR

MODEL = "icefireman/injection_classifier_eth"
TOKEN_ENV = "HF_TOKEN_DOCS"    # this repo's own token variable (D98); HF_TOKEN is the fallback
REVISION = "89c8fc5ad56e245f0455fc48d955753408346314"
NEEDED = ("config.json", "model.safetensors", "tokenizer.json", "tokenizer_config.json")
OPTIONAL = ("LICENSE", "NOTICE", "README.md", "training_meta.json")


def model_present(folder: Path = MODEL_DIR) -> bool:
    return all((folder / name).is_file() and (folder / name).stat().st_size > 0 for name in NEEDED)


def ensure_model(folder: Path = MODEL_DIR, *, token=None) -> Path:
    """The model folder, downloading the pinned revision first if files are missing.

    `token` is a callable that returns a Hugging Face token (or None), asked only if Hugging Face
    refuses the download without one; the default never asks."""
    folder = Path(folder)
    folder.mkdir(parents=True, exist_ok=True)
    if not model_present(folder):
        from huggingface_hub import snapshot_download
        TokenSession(MODEL, token, env=TOKEN_ENV).run(
            lambda tok: snapshot_download(MODEL, revision=REVISION, local_dir=folder,
                                          allow_patterns=[*NEEDED, *OPTIONAL], token=tok))
        if not model_present(folder):
            raise RuntimeError(f"download finished but files are missing in {folder}")
    return folder


def main() -> int:
    already = model_present()
    try:
        path = ensure_model(token=lambda: ask_token(MODEL))
    except RuntimeError as exc:
        print(exc, file=sys.stderr)
        return 1
    print(f"{MODEL}@{REVISION[:8]} {'already present' if already else 'downloaded'} -> {path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
