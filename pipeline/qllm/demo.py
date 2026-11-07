"""Run the Q-LLM on a sanitized text file (split into chunks on blank lines).

    python -m pipeline.qllm.demo pipeline/qllm/samples/payment_ok.txt
    QLLM_MODEL=qwen3:8b python -m pipeline.qllm.demo pipeline/qllm/samples/payment_conflict.txt
"""
from __future__ import annotations

import sys
from pathlib import Path

from .extract import (BackendError, ExtractionConflict, NothingFound, QLLMError,
                      build_default_backend_from_env, extract_record)


def split_chunks(text: str, max_chars: int = 1500) -> list[str]:
    chunks, cur = [], ""
    for para in (p.strip() for p in text.split("\n\n")):
        if not para:
            continue
        if cur and len(cur) + len(para) + 2 > max_chars:
            chunks.append(cur)
            cur = ""
        cur = f"{cur}\n\n{para}" if cur else para
    if cur:
        chunks.append(cur)
    return chunks


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit("usage: python -m pipeline.qllm.demo FILE.txt")
    path = Path(sys.argv[1])
    chunks = split_chunks(path.read_text(encoding="utf-8"))
    print(f"{path.name}: {len(chunks)} chunk(s)", file=sys.stderr)

    try:
        result = extract_record(chunks, build_default_backend_from_env(), source=path.name)
    except (NothingFound, ExtractionConflict, QLLMError, BackendError) as exc:
        print(f"STOP: {exc}", file=sys.stderr)
        raise SystemExit(1) from exc

    v = result.value
    print("diagnostics:", "; ".join(result.diagnostics), file=sys.stderr)
    print(f"address : {v.address}")
    print(f"amount  : {v.amount} {v.unit}   (= {v.amount_wei} wei)")
    print(f"name    : {v.name!r}   (display only)")
    print(f"source  : {result.source} chunk {result.chunk_index}   [untrusted -> approval required]")
    for note in v.notes:
        print(f"note    : {note}")


if __name__ == "__main__":
    main()
