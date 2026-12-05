"""Filesystem anchors. Everything is located relative to the repo, never the CWD."""
from __future__ import annotations

from pathlib import Path

PIPELINE_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = PIPELINE_DIR.parent
SCHEMAS_DIR = REPO_ROOT / "schemas"
PROMPTS_DIR = PIPELINE_DIR / "prompts"
UTILITIES_DIR = PIPELINE_DIR / "utilities"
READERS_DIR = PIPELINE_DIR / "readers"
ENV_FILE = PIPELINE_DIR / ".env"
