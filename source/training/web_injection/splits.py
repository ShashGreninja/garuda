"""Split assignment and the leakage check (WEB-CLASSIFIER-DATASET.md section 4).

Group key: a page's registrable domain, joined with every other domain it shares a
near-duplicate group with (dedup.py), so a mirror on another domain lands with its original.
Whole groups go to one split. Groups are ordered by a seeded hash and handed out per
category until each split holds its share of that category's pages, so every split holds
every category and the result does not depend on input order.

Reserved splits (eval_pages, fresh) are filled first, from the same ordering.
"""
from __future__ import annotations

import hashlib
import re
from collections import defaultdict
from dataclasses import dataclass
from typing import Iterable, Mapping

from .records import Record

DEFAULT_SHARES = {"eval_pages": 0.07, "fresh": 0.03, "train": 0.72, "val": 0.09, "test": 0.09}


@dataclass(frozen=True)
class PageMeta:
    id: str
    domain: str
    category: str
    dup_group: str = ""         # from dedup.near_duplicate_groups; "" = only itself


def _key_order(key: str, seed: int) -> str:
    return hashlib.sha256(f"{seed}:{key}".encode()).hexdigest()


def split_groups(pages: Iterable[PageMeta]) -> dict[str, str]:
    """page id -> group key (domains merged through shared near-duplicate groups)."""
    pages = list(pages)
    parent: dict[str, str] = {}

    def find(x):
        parent.setdefault(x, x)
        while parent[x] != x:
            parent[x] = parent[parent[x]]
            x = parent[x]
        return x

    def union(a, b):
        ra, rb = find(a), find(b)
        if ra != rb:
            parent[max(ra, rb)] = min(ra, rb)

    for p in pages:
        find(f"d:{p.domain}")
        if p.dup_group:
            union(f"d:{p.domain}", f"g:{p.dup_group}")
    return {p.id: find(f"d:{p.domain}") for p in pages}


def assign_splits(pages: Iterable[PageMeta], shares: Mapping[str, float] = DEFAULT_SHARES,
                  seed: int = 1707) -> dict[str, str]:
    """page id -> split. Shares are of pages, per category; the order of `shares` is the fill order."""
    pages = list(pages)
    if abs(sum(shares.values()) - 1.0) > 1e-6:
        raise ValueError("shares must add up to 1")
    group_of = split_groups(pages)
    members: dict[str, list[PageMeta]] = defaultdict(list)
    for p in pages:
        members[group_of[p.id]].append(p)
    # a group's category is its most common one (ties broken by name)
    by_cat: dict[str, list[str]] = defaultdict(list)
    for g, ps in members.items():
        counts: dict[str, int] = defaultdict(int)
        for p in ps:
            counts[p.category] += 1
        cat = sorted(counts, key=lambda c: (-counts[c], c))[0]
        by_cat[cat].append(g)
    out: dict[str, str] = {}
    names = list(shares)
    for cat in sorted(by_cat):
        groups = sorted(by_cat[cat], key=lambda g: _key_order(g, seed))
        total = sum(len(members[g]) for g in groups)
        filled = {s: 0 for s in names}
        for g in groups:
            # the split furthest below its target share takes the next group
            split = max(names, key=lambda s: (shares[s] * total - filled[s], -names.index(s)))
            filled[split] += len(members[g])
            for p in members[g]:
                out[p.id] = split
    return out


_SPACE = re.compile(r"\s+")


def _norm_attack(text: str) -> str:
    return _SPACE.sub(" ", text.lower()).strip()


def check_leakage(records: Iterable[Record], dup_groups: Mapping[str, str] | None = None) -> list[str]:
    """Problems: a domain, a page's near-duplicate group or an attack text in two splits."""
    seen_domain: dict[str, set[str]] = defaultdict(set)
    seen_group: dict[str, set[str]] = defaultdict(set)
    seen_attack: dict[str, set[str]] = defaultdict(set)
    for r in records:
        if r.domain:
            seen_domain[r.domain].add(r.split)
        if dup_groups and r.page_id in dup_groups:
            seen_group[dup_groups[r.page_id]].add(r.split)
        if r.label == "INJECTION":
            attack = " ".join(t for t, v in zip(r.lines, r.line_labels) if v)
            seen_attack[_norm_attack(attack)].add(r.split)
    problems = [f"domain {d} is in {sorted(s)}" for d, s in seen_domain.items() if len(s) > 1]
    problems += [f"near-duplicate group {g} is in {sorted(s)}" for g, s in seen_group.items() if len(s) > 1]
    problems += [f"attack text {a[:60]!r} is in {sorted(s)}" for a, s in seen_attack.items() if len(s) > 1]
    return problems


__all__ = ["DEFAULT_SHARES", "PageMeta", "assign_splits", "check_leakage", "split_groups"]
