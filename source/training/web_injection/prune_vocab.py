"""Shrink the base model's vocabulary to the tokens our data uses (B1, D95), by ID remap.

    uv run python -m training.web_injection.prune_vocab [--base data/base/guard-base] [--out data/base/pruned]

Why a remap and not a new tokenizer: the tokenizer is a BPE with byte fallback, built by merges;
deleting vocabulary entries can break merges that longer tokens rely on and silently change how
English text is cut. So the tokenizer stays exactly as it is, and a table `remap[old_id] = new_id`
maps its output onto a smaller embedding table. A dropped ID maps to [UNK]. Exact for every kept token.

Kept: every ID seen when tokenizing the data (pages of every split, attacks, generated text,
pastes, templates) except a held-out 5% of pages, plus every special token, every byte-fallback
token and every single-character token (so unusual text degrades to bytes, not to [UNK]).
Check: the held-out pages must tokenize with at most MAX_UNK_RATE of their tokens becoming [UNK].

Writes to --out: model.safetensors (embedding rows sliced, every other tensor unchanged),
config.json (vocab_size and special IDs updated), the original tokenizer files, remap.npy (int32,
one entry per original ID) and prune_meta.json (sizes, the check, SHA-256 of every file).
"""
from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import shutil
import sys
from pathlib import Path

import numpy as np

from .cc import DATA

MAX_UNK_RATE = 0.001
HOLDOUT_PERCENT = 5
TOKENIZER_FILES = ("tokenizer.json", "tokenizer_config.json", "special_tokens_map.json", "tokenizer.model")


def held_out(page_id: str) -> bool:
    return int(hashlib.sha1(f"prune:{page_id}".encode()).hexdigest(), 16) % 100 < HOLDOUT_PERCENT


def corpus(data: Path = DATA):
    """(is_held_out, text) for every piece of text the model will see."""
    for path in (data / "pages" / "pages.jsonl.gz", data / "templates" / "pages" / "pages.jsonl.gz"):
        if path.exists():
            with gzip.open(path, "rt", encoding="utf-8") as f:
                for line in f:
                    p = json.loads(line)
                    yield held_out(p["page_id"]), "\n".join(p["lines"])
    for path in (data / "attacks" / "pool.jsonl", data / "gen" / "collected.jsonl", data / "templates" / "attacks.jsonl"):
        if path.exists():
            with path.open(encoding="utf-8") as f:
                for line in f:
                    yield False, json.loads(line)["text"]


def always_keep(tok) -> set[int]:
    keep = set(tok.all_special_ids)
    for token, idx in tok.get_vocab().items():
        if (token.startswith("<0x") and token.endswith(">") and len(token) == 6) or len(token) == 1:
            keep.add(idx)                       # byte fallback and single characters
    return keep


def build_remap(seen: np.ndarray, keep: set[int], unk_id: int) -> tuple[np.ndarray, np.ndarray]:
    """seen: counts per old ID. Returns (kept old IDs in order, remap old->new with unk for the rest)."""
    mask = seen > 0
    for k in keep:
        mask[k] = True
    kept = np.flatnonzero(mask)
    remap = np.full(len(seen), -1, dtype=np.int64)
    remap[kept] = np.arange(len(kept))
    remap[remap < 0] = remap[unk_id]
    return kept, remap.astype(np.int32)


def embedding_key(tensors: dict, vocab_size: int) -> str:
    keys = [k for k, v in tensors.items() if v.ndim == 2 and v.shape[0] == vocab_size]
    if len(keys) != 1:
        raise SystemExit(f"expected one tensor with {vocab_size} rows, found {keys}")
    return keys[0]


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def prune(base: Path, out: Path) -> dict:
    from safetensors.numpy import load_file, save_file
    from transformers import AutoTokenizer
    tok = AutoTokenizer.from_pretrained(str(base), local_files_only=True)
    config = json.loads((base / "config.json").read_text())
    vocab_size = config["vocab_size"]
    seen = np.zeros(vocab_size, dtype=np.int64)
    held: list[str] = []
    n = 0
    for is_held, text in corpus():
        if is_held:
            held.append(text)
            continue
        flat = [i for ids in tok(text.split("\n"), add_special_tokens=False)["input_ids"] for i in ids]
        if flat:
            np.add.at(seen, np.asarray(flat, dtype=np.int64), 1)
        n += 1
        if n % 2000 == 0:
            print(f"  counted {n} texts", file=sys.stderr)
    unk_id = tok.unk_token_id if tok.unk_token_id is not None else tok.pad_token_id
    kept, remap = build_remap(seen, always_keep(tok), unk_id)
    unk_new = int(remap[unk_id])
    total = unk = 0
    for text in held:
        for ids in tok(text.split("\n"), add_special_tokens=False)["input_ids"]:
            mapped = remap[np.asarray(ids, dtype=np.int64)] if ids else np.array([], dtype=np.int32)
            total += len(ids)
            unk += int(np.sum((mapped == unk_new) & (np.asarray(ids) != unk_id)))
    rate = unk / max(1, total)
    if rate > MAX_UNK_RATE:
        raise SystemExit(f"held-out pages lose {rate:.4%} of tokens to [UNK] (limit {MAX_UNK_RATE:.2%}); keep more tokens")

    weights = {}
    for f in sorted(base.glob("*.safetensors")):
        weights.update(load_file(str(f)))
    params_before = int(sum(v.size for v in weights.values()))
    key = embedding_key(weights, vocab_size)
    weights[key] = np.ascontiguousarray(weights[key][kept])
    out.mkdir(parents=True, exist_ok=True)
    save_file(weights, str(out / "model.safetensors"), metadata={"format": "pt"})
    new_config = dict(config, vocab_size=int(len(kept)))
    for field in ("pad_token_id", "bos_token_id", "eos_token_id", "cls_token_id", "sep_token_id", "mask_token_id",
                  "unk_token_id"):
        if isinstance(config.get(field), int):
            new_config[field] = int(remap[config[field]])
    (out / "config.json").write_text(json.dumps(new_config, indent=2))
    for name in TOKENIZER_FILES:
        if (base / name).exists():
            shutil.copy2(base / name, out / name)
    np.save(out / "remap.npy", remap)
    meta = {
        "original_vocab": int(vocab_size), "kept_vocab": int(len(kept)), "embedding_tensor": key,
        "held_out_tokens": int(total), "held_out_unk_rate": rate, "max_unk_rate": MAX_UNK_RATE,
        "params_before": params_before,
        "params_after": int(sum(v.size for v in weights.values())),
        "special_ids_new": {f: new_config[f] for f in new_config if f.endswith("_token_id")},
    }
    meta["sha256"] = {p.name: sha256(p) for p in sorted(out.iterdir()) if p.is_file() and p.name != "prune_meta.json"}
    (out / "prune_meta.json").write_text(json.dumps(meta, indent=1))
    return meta


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.prune_vocab")
    ap.add_argument("--base", type=Path, default=DATA / "base" / "guard-base")
    ap.add_argument("--out", type=Path, default=DATA / "base" / "pruned")
    args = ap.parse_args(argv)
    print(json.dumps(prune(args.base, args.out), indent=1))


if __name__ == "__main__":
    main()
