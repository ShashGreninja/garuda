"""Fetch both locked classifiers anonymously: the repositories are public (pipeline D146)."""

import sys
import time
from pathlib import Path

from huggingface_hub import hf_hub_download

from pipeline.injection import download as document, web_download as web


def fetch_classifiers(root: Path) -> None:
    started = time.monotonic()
    for module, repo, folder in (
        (document, document.MODEL, "injection_classifier"),
        (web, web.REPO, "web_classifier"),
    ):
        def fetch(name, destination, module=module, repo=repo):
            try:
                return Path(hf_hub_download(
                    repo, f"{module.SUBFOLDER}/{name}", revision=module.REVISION,
                    local_dir=destination, token=False,
                ))
            except Exception as exc:
                raise RuntimeError(f"{repo}: classifier download failed ({type(exc).__name__})") from None

        module.ensure_model(root / folder, download=fetch)
    print(f"Classifier download and verification: {time.monotonic() - started:.1f}s")


if __name__ == "__main__":
    try:
        fetch_classifiers(Path("pipeline/injection/models"))
    except RuntimeError as exc:
        sys.exit(str(exc))
