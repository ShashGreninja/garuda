"""Near-duplicate pages and texts: MinHash over word shingles, with LSH banding.

Mirrors, forks and copied documentation on different domains must land in one split
(WEB-CLASSIFIER-DATASET.md section 4), and copies must be dropped before anyone renders or labels them.
Pure numpy, no extra dependency.

  near_duplicate_groups({id: text}, threshold=0.8) -> {id: group id}
Every id gets a group; texts with an estimated Jaccard similarity of their 5-word shingle
sets at or above `threshold` share one (transitively).
"""
from __future__ import annotations

import hashlib
import re
from typing import Mapping

import numpy as np

SHINGLE_WORDS = 5
NUM_PERM = 128
BANDS, ROWS = 16, 8          # 16 x 8 = 128; candidate pairs from Jaccard ~0.7 up
_PRIME = np.uint64((1 << 61) - 1)
_MAX = np.uint64((1 << 32) - 1)
_WORD = re.compile(r"\w+", re.UNICODE)


def shingles(text: str, k: int = SHINGLE_WORDS) -> np.ndarray:
    """Hashes (uint64, 32 bits used) of the text's k-word shingles, lower-cased."""
    words = _WORD.findall(text.lower())
    if len(words) < k:
        grams = [" ".join(words)] if words else []
    else:
        grams = {" ".join(words[i:i + k]) for i in range(len(words) - k + 1)}
    vals = {int.from_bytes(hashlib.blake2b(g.encode(), digest_size=4).digest(), "little") for g in grams}
    return np.fromiter(vals, dtype=np.uint64, count=len(vals))


class MinHasher:
    def __init__(self, num_perm: int = NUM_PERM, seed: int = 1707):
        rng = np.random.default_rng(seed)
        # a, b and x are below 2**32, so a*x stays below 2**64 and never overflows uint64
        self.a = rng.integers(1, 1 << 32, size=num_perm, dtype=np.uint64)
        self.b = rng.integers(0, 1 << 32, size=num_perm, dtype=np.uint64)

    def signature(self, hashes: np.ndarray) -> np.ndarray:
        if hashes.size == 0:
            return np.full(self.a.shape, _MAX, dtype=np.uint64)
        x = hashes[:, None]
        return (((self.a * x) % _PRIME + self.b) % _PRIME & _MAX).min(axis=0)


def jaccard_estimate(s1: np.ndarray, s2: np.ndarray) -> float:
    return float(np.mean(s1 == s2))


class _UnionFind:
    def __init__(self, items):
        self.parent = {i: i for i in items}

    def find(self, i):
        while self.parent[i] != i:
            self.parent[i] = self.parent[self.parent[i]]
            i = self.parent[i]
        return i

    def union(self, a, b):
        ra, rb = self.find(a), self.find(b)
        if ra != rb:
            self.parent[max(ra, rb)] = min(ra, rb)


def near_duplicate_groups(texts: Mapping[str, str], threshold: float = 0.8, seed: int = 1707) -> dict[str, str]:
    hasher = MinHasher(seed=seed)
    ids = list(texts)
    sigs = {i: hasher.signature(shingles(texts[i])) for i in ids}
    uf = _UnionFind(ids)
    for band in range(BANDS):
        buckets: dict[bytes, list[str]] = {}
        for i in ids:
            if not shingles_present(sigs[i]):
                continue
            key = sigs[i][band * ROWS:(band + 1) * ROWS].tobytes()
            buckets.setdefault(key, []).append(i)
        for members in buckets.values():
            first = members[0]
            for other in members[1:]:
                if uf.find(first) != uf.find(other) and jaccard_estimate(sigs[first], sigs[other]) >= threshold:
                    uf.union(first, other)
    return {i: uf.find(i) for i in ids}


def shingles_present(sig: np.ndarray) -> bool:
    return bool((sig != _MAX).any())


__all__ = ["MinHasher", "jaccard_estimate", "near_duplicate_groups", "shingles"]
