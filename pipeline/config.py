"""All tunable limits in one place. Every value can be overridden by an environment variable.

Limits are part of the security design (compute budget, blast radius), so they are
explicit and documented rather than scattered through the code.
"""
from __future__ import annotations

import os
from dataclasses import dataclass, field
from pathlib import Path


def _int(name: str, default: int) -> int:
    raw = os.environ.get(name, "").strip()
    if not raw:
        return default
    value = int(raw)
    if value <= 0:
        raise ValueError(f"{name} must be a positive integer")
    return value


def _float(name: str, default: float) -> float:
    raw = os.environ.get(name, "").strip()
    return float(raw) if raw else default


def _bool(name: str, default: bool) -> bool:
    raw = os.environ.get(name, "").strip().lower()
    if not raw:
        return default
    return raw in ("1", "true", "yes", "on")


@dataclass(frozen=True)
class Settings:
    # --- model transport -------------------------------------------------
    backend: str = field(default_factory=lambda: os.environ.get("LLM_BACKEND", "ollama"))
    llm_host: str = field(default_factory=lambda: os.environ.get("LLM_HOST", "http://127.0.0.1:11434"))
    pllm_model: str = field(default_factory=lambda: os.environ.get("PLLM_MODEL", os.environ.get("LLM_MODEL", "qwen2.5:3b")))
    qllm_model: str = field(default_factory=lambda: os.environ.get("QLLM_MODEL", os.environ.get("LLM_MODEL", "qwen2.5:3b")))
    llm_timeout_s: float = field(default_factory=lambda: _float("LLM_TIMEOUT", 120.0))
    # Model calls go to loopback only, unless the user explicitly opts in (privacy, user control).
    allow_remote_llm: bool = field(default_factory=lambda: _bool("ALLOW_REMOTE_LLM", False))

    # --- user prompt -----------------------------------------------------
    max_prompt_chars: int = field(default_factory=lambda: _int("MAX_PROMPT_CHARS", 2000))
    max_direct_payments: int = field(default_factory=lambda: _int("MAX_DIRECT_PAYMENTS", 10))
    max_clarify_rounds: int = field(default_factory=lambda: _int("MAX_CLARIFY_ROUNDS", 3))

    # --- documents -------------------------------------------------------
    max_file_bytes: int = field(default_factory=lambda: _int("MAX_FILE_BYTES", 20_000_000))
    max_pdf_pages: int = field(default_factory=lambda: _int("MAX_PDF_PAGES", 200))
    max_ocr_pages: int = field(default_factory=lambda: _int("MAX_OCR_PAGES", 30))
    worker_timeout_s: int = field(default_factory=lambda: _int("WORKER_TIMEOUT", 300))
    qllm_chunk_chars: int = field(default_factory=lambda: _int("QLLM_CHUNK_CHARS", 3500))
    max_qllm_chunks: int = field(default_factory=lambda: _int("MAX_QLLM_CHUNKS", 40))
    max_batch: int = field(default_factory=lambda: _int("MAX_BATCH", 50))

    # --- web -------------------------------------------------------------
    web_max_bytes: int = field(default_factory=lambda: _int("WEB_MAX_BYTES", 2_000_000))
    web_timeout_s: float = field(default_factory=lambda: _float("WEB_TIMEOUT", 10.0))

    # --- review ----------------------------------------------------------
    # Warn (never block: caps are the policy engine's job) above this many ETH per payment.
    large_amount_eth: str = field(default_factory=lambda: os.environ.get("LARGE_AMOUNT_ETH", "1"))

    # --- local state -----------------------------------------------------
    state_dir: Path = field(default_factory=lambda: Path(os.environ.get(
        "PIPELINE_STATE_DIR", str(Path.home() / ".ethereum_llm"))))


def settings() -> Settings:
    return Settings()
