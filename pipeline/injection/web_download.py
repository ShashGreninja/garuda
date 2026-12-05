"""Make sure the pinned web and paste model (D95, D104) is in its folder (one time).

    uv run python -m pipeline.injection.web_download

The folder is pipeline/injection/models/web_classifier/ (git-ignored), or
$WEB_INJECTION_MODEL_DIR. It holds three files from one pinned Hugging Face revision:
model_int8.onnx, tokenizer.json and calibration.json. Each is checked against its SHA-256
below after download, and again whenever a file is already there: a file that doesn't match
is replaced, and a download that doesn't match is deleted and refused. After this, the
worker (web_worker.py) runs offline.

REVISION and SHA256 pin the released model (D105); a release with no pins refuses to run.

The repository is private, so the download needs a Hugging Face token that can read it. It is
taken from $HF_TOKEN_WEB, else $HF_TOKEN or a `hf auth login` on this machine; if neither works and this is a
terminal, the command asks for it (hidden input; hf_token.py). The token is only passed to Hugging Face for
this download: it is never printed, logged or saved.
"""
from __future__ import annotations

import argparse
import hashlib
import shutil
import sys
from pathlib import Path

from .hf_token import TokenSession, ask_token
from .model_dir import WEB_MODEL_DIR

REPO = "goohhhhhhh/2.9"
TOKEN_ENV = "HF_TOKEN_WEB"     # this repo's own token variable (D108); HF_TOKEN is the fallback
SUBFOLDER = "release"
REVISION = "ebadd4c6cf20ea8d3a8959a84891377bf9d28420"   # the release commit on REPO (mine1, D105)
SHA256: dict[str, str] = {          # mine1, exported 2026-12-01 (D105)
    "model_int8.onnx": "4785274ee0c30e9f157d2312dc000fcedc07d6724262c57e9844fca1fb044cc3",
    "tokenizer.json": "d7b0f29200689f4cfd05500ca27aefde6b640efed487b8d9f8f7005beeac61b1",
    "calibration.json": "bb745555afa356856631569ae961d086acd7d60c0af106aa374a693b6dee09b9",
}
NEEDED = ("model_int8.onnx", "tokenizer.json", "calibration.json")


def _sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def model_ok(folder: Path = WEB_MODEL_DIR, sha256: dict[str, str] | None = None) -> bool:
    sha256 = SHA256 if sha256 is None else sha256
    return bool(sha256) and all((folder / n).is_file() and _sha256(folder / n) == sha256.get(n) for n in NEEDED)


def ensure_model(folder: Path = WEB_MODEL_DIR, *, repo: str = REPO, revision: str = REVISION,
                 sha256: dict[str, str] | None = None, download=None, token=None,
                 anonymous_first: bool = False) -> Path:
    """The model folder, downloading the pinned files first if any is missing or doesn't match.

    `token` is a callable that returns a Hugging Face token (or None), asked only if Hugging Face
    refuses the download without one; the default never asks."""
    sha256 = SHA256 if sha256 is None else sha256
    if not revision or set(sha256) != set(NEEDED):
        raise RuntimeError("the web model has not been released yet (no pinned revision in web_download.py)")
    folder = Path(folder)
    folder.mkdir(parents=True, exist_ok=True)
    if model_ok(folder, sha256):
        return folder
    if download is None:
        from huggingface_hub import hf_hub_download
        hub = TokenSession(repo, token, env=TOKEN_ENV, anonymous_first=anonymous_first)

        def download(name: str, dest: Path) -> Path:
            return hub.run(lambda tok: Path(hf_hub_download(repo, f"{SUBFOLDER}/{name}", revision=revision,
                                                            local_dir=dest, token=tok)))
    staging = folder / ".download"
    shutil.rmtree(staging, ignore_errors=True)
    staging.mkdir()
    try:
        for name in NEEDED:
            got = download(name, staging)
            if _sha256(got) != sha256[name]:
                raise RuntimeError(f"{name} from {repo}@{revision[:8]} does not match its pinned SHA-256")
            got.replace(folder / name)
    finally:
        shutil.rmtree(staging, ignore_errors=True)
    if not model_ok(folder, sha256):
        raise RuntimeError(f"download finished but the files in {folder} do not match")
    return folder


def main() -> int:
    parser = argparse.ArgumentParser(description="Download and verify the pinned web model.")
    parser.add_argument("--anonymous-first", action="store_true", help="send credentials only after access is denied")
    args = parser.parse_args()
    already = model_ok()
    try:
        path = ensure_model(token=lambda: ask_token(REPO), anonymous_first=args.anonymous_first)
    except RuntimeError as exc:
        print(exc, file=sys.stderr)
        return 1
    print(f"{REPO}@{REVISION[:8]} {'already present' if already else 'downloaded'} -> {path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
