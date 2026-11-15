"""Make sure the pinned injection classifier is in the repo's model folder (one time).

    uv run python -m pipeline.injection.download

Copied from branch f010102_ocr_injection. The model lives in
pipeline/injection/models/injection_classifier/ (git-ignored). If the
folder already has every needed file, nothing is downloaded. Otherwise the pinned
revision is downloaded from Hugging Face into that folder. After this, classifier.py
runs offline: it loads only from the folder. INJECTION_MODEL_DIR overrides the folder.
"""
from __future__ import annotations

from pathlib import Path

from .model_dir import MODEL_DIR

MODEL = "icefireman/injection_classifier_eth"
REVISION = "89c8fc5ad56e245f0455fc48d955753408346314"
NEEDED = ("config.json", "model.safetensors", "tokenizer.json", "tokenizer_config.json")
OPTIONAL = ("LICENSE", "NOTICE", "README.md", "training_meta.json")


def model_present(folder: Path = MODEL_DIR) -> bool:
    return all((folder / name).is_file() and (folder / name).stat().st_size > 0 for name in NEEDED)


def ensure_model(folder: Path = MODEL_DIR) -> Path:
    """The model folder, downloading the pinned revision first if files are missing."""
    folder = Path(folder)
    folder.mkdir(parents=True, exist_ok=True)
    if not model_present(folder):
        from huggingface_hub import snapshot_download
        snapshot_download(MODEL, revision=REVISION, local_dir=folder,
                          allow_patterns=[*NEEDED, *OPTIONAL])
        if not model_present(folder):
            raise RuntimeError(f"download finished but files are missing in {folder}")
    return folder


def main():
    already = model_present()
    path = ensure_model()
    print(f"{MODEL}@{REVISION[:8]} {'already present' if already else 'downloaded'} -> {path}")


if __name__ == "__main__":
    main()
