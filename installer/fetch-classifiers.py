"""Fetch both locked classifiers with one in-memory credential."""

import argparse
import os
import sys
import time
from pathlib import Path

from huggingface_hub import get_token, hf_hub_download

from pipeline.injection import download as document, web_download as web
from pipeline.injection.hf_token import ask_token, no_access


def fetch_classifiers(root: Path, *, anonymous: bool = False) -> None:
    token = False if anonymous else (os.environ.get("HF_TOKEN", "").strip() or False)
    started = time.monotonic()
    for module, repo, folder in (
        (document, document.MODEL, "injection_classifier"),
        (web, web.REPO, "web_classifier"),
    ):
        def fetch(name, destination):
            nonlocal token

            def download():
                return Path(hf_hub_download(
                    repo, f"{module.SUBFOLDER}/{name}", revision=module.REVISION,
                    local_dir=destination, token=token,
                ))

            try:
                return download()
            except Exception as exc:
                if not no_access(exc):
                    raise RuntimeError(f"{repo}: classifier download failed ({type(exc).__name__})") from None
                if anonymous or token:
                    access = "anonymous access" if anonymous else "the supplied read token"
                    raise RuntimeError(f"{repo} refused {access}") from None
            token = get_token() or ask_token(repo)
            if not token:
                raise RuntimeError(f"{repo} requires an HF_TOKEN with read access to both classifiers")
            try:
                return download()
            except Exception as exc:
                if no_access(exc):
                    raise RuntimeError(f"{repo} refused the supplied read token") from None
                raise RuntimeError(f"{repo}: classifier download failed ({type(exc).__name__})") from None

        module.ensure_model(root / folder, download=fetch)
    print(f"Classifier download and verification: {time.monotonic() - started:.1f}s")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--anonymous", action="store_true")
    args = parser.parse_args()
    try:
        fetch_classifiers(Path("pipeline/injection/models"), anonymous=args.anonymous)
    except RuntimeError as exc:
        sys.exit(str(exc))
