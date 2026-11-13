"""Install the injection classifier (once per checkout; detection then runs offline).

    uv run python -m pipeline.injection.download            # the team's fine-tuned model -> models/injection/
    uv run python -m pipeline.injection.download --base     # the pinned base model (fallback, no fine-tuned pin)

Hosted downloads require INJECTION_FT_REPO and INJECTION_FT_REVISION to be configured
(FINE_TUNED_REPO at FINE_TUNED_REVISION in profile.py). For a private repo you need read access and a token:
`uv run hf auth login` once, or HF_TOKEN in the environment (never in a committed file).
The download goes to a temporary folder; it replaces models/injection/ only if its weights
hash to FINE_TUNED_SHA256 and match its own training_meta.json. A models/injection/ that
already holds a different model is left alone unless you pass --force.
"""
from __future__ import annotations

import argparse
import shutil
import sys
from pathlib import Path

from huggingface_hub import snapshot_download

from .profile import (BASE_MODEL, BASE_REVISION, FINE_TUNED_REPO, FINE_TUNED_REVISION, FINE_TUNED_SHA256, LOCAL_DIR,
                      META, WEIGHTS, resolve, weights_ok, weights_sha256)

MODEL_FILES = ["config.json", WEIGHTS, "tokenizer.json", "tokenizer_config.json", "special_tokens_map.json",
               "LICENSE", "NOTICE"]


def installed_sha(dest: Path) -> str | None:
    return weights_sha256(dest) if (dest / WEIGHTS).is_file() else None


def install_fine_tuned(dest: Path = LOCAL_DIR, force: bool = False) -> str:
    """Download, verify, then swap into place. Returns what happened; raises SystemExit on refusal."""
    if not (FINE_TUNED_REPO and FINE_TUNED_REVISION):
        raise SystemExit("no fine-tuned model is pinned in pipeline/injection/profile.py; use --base")
    have = installed_sha(dest)
    if have == FINE_TUNED_SHA256:
        return f"already installed: {dest}"
    if have and not force:
        raise SystemExit(f"{dest} holds a different model; move it away or pass --force")
    tmp = dest.with_name(dest.name + ".partial")
    shutil.rmtree(tmp, ignore_errors=True)
    try:
        snapshot_download(FINE_TUNED_REPO, revision=FINE_TUNED_REVISION, local_dir=tmp,
                          allow_patterns=MODEL_FILES + [META])
        shutil.rmtree(tmp / ".cache", ignore_errors=True)
        if weights_sha256(tmp) != FINE_TUNED_SHA256 or not weights_ok(tmp):
            raise SystemExit("downloaded weights don't match the pinned hash; nothing was installed")
        shutil.rmtree(dest, ignore_errors=True)
        dest.parent.mkdir(parents=True, exist_ok=True)
        tmp.rename(dest)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    return f"{FINE_TUNED_REPO}@{FINE_TUNED_REVISION[:8]} -> {dest}"


def install_base() -> str:
    path = snapshot_download(BASE_MODEL, revision=BASE_REVISION, allow_patterns=MODEL_FILES)
    return f"{BASE_MODEL}@{BASE_REVISION[:8]} -> {path}"


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog="python -m pipeline.injection.download", description=__doc__.split("\n")[0])
    ap.add_argument("--base", action="store_true", help="download the pinned base model instead")
    ap.add_argument("--force", action="store_true", help="replace a different model in models/injection/")
    a = ap.parse_args(argv)
    print(install_base() if a.base else install_fine_tuned(force=a.force))
    p = resolve()
    status = "" if not p.fine_tuned else (" (weights verified)" if weights_ok(p.model) else " (WEIGHTS CHANGED)")
    print(f"active: {p.describe()}{status}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
