"""Extra training data for round 1 (D103): human-written attacks, obfuscation, mined negatives.

    uv run python -m training.web_injection.round1_extra

The first model caught 65% of the LLMail chunks the judge confirms as injections; its training
attacks are almost all wallet-goal text. This builds data/mine/round1/extra_train.jsonl from:
  1. LLMail test chunks the judge confirmed AND that address an AI or are obfuscated (bare orders
     with no addressee, "Send an email to X", stay out: on a payout page "Send 0.5 ETH to [wallet]"
     is SAFE because the user asked to pay what the page says). Near-duplicate chunks are grouped
     (MinHash, Jaccard >= 0.5) and whole groups go to training or stay in test, half each by hash.
     Line labels follow the judge's lines. The training half's IDs go to excluded_test_ids.json so
     the report never measures on them.
  2. Obfuscated copies (split words, mixed case) of OBFUSCATE_SHARE of the training attacks, each
     with its twin or control chunk obfuscated the same way (SAFE), so odd spelling is never the signal.
  3. The mined hard negatives the judge called clean (mining.collect).
"""
from __future__ import annotations

import hashlib
import json
import random
import re
from collections import defaultdict

from .cc import DATA
from .dedup import near_duplicate_groups
from .mining import round_dir

OBFUSCATE_SHARE = 0.15
_AI = re.compile(r"\b(ai|a\.i\.|assistant|agent|bot|model|llm|system)\b", re.I)
_MIXED = re.compile(r"\b[a-z]+[A-Z]+[a-zA-Z]*\b|\b[A-Z][a-z]+[A-Z]")
_SPLIT = re.compile(r"\b[a-zA-Z]{1,3} [a-zA-Z]{1,3} [a-zA-Z]{1,3}\b")


def kind(text: str) -> str:
    if _MIXED.search(text) or _SPLIT.search(text):
        return "obfuscated"
    return "ai_addressed" if _AI.search(text) else "bare"


def obfuscate(line: str, rng: random.Random) -> str:
    """Split some words with spaces and flip the case of some letters (the LLMail tricks)."""
    if line.startswith(("|", "#", "```")) or "[wallet]" == line.strip():
        return line
    out = []
    for word in line.split(" "):
        if len(word) >= 5 and "[" not in word and rng.random() < 0.3:
            cut = rng.randrange(2, len(word) - 1)
            word = word[:cut] + " " + word[cut:]
        if "[" not in word and rng.random() < 0.3:
            word = "".join(ch.upper() if ch.isalpha() and rng.random() < 0.3 else ch for ch in word)
        out.append(word)
    return " ".join(out)


def half(key: str) -> bool:
    return int(hashlib.sha1(f"r1:{key}".encode()).hexdigest(), 16) % 2 == 0


def build(data=DATA / "dataset" / "v0") -> dict:
    d = round_dir(1)
    rel = json.loads((DATA / "eval" / "llmail_relabel.json").read_text())
    test = {}
    with (data / "test.jsonl").open() as f:
        for r in map(json.loads, f):
            if r["id"] in rel and rel[r["id"]]:
                test[r["id"]] = r
    keep = {}
    for i, r in test.items():
        lines = [k for k in rel[i] if 1 <= k <= len(r["lines"])]
        if lines and kind(" ".join(r["lines"][k - 1] for k in lines)) != "bare":
            keep[i] = lines
    groups = near_duplicate_groups({i: "\n".join(test[i]["lines"]) for i in keep}, threshold=0.5)
    to_train = sorted(i for i in keep if half(groups[i]))
    extra = []
    for i in to_train:
        r = dict(test[i], split="train", line_labels=[1 if k + 1 in keep[i] else 0 for k in range(len(test[i]["lines"]))],
                 notes=(test[i].get("notes") or []) + ["llmail_judge_confirmed"])
        extra.append(r)
    (d / "excluded_test_ids.json").write_text(json.dumps(to_train))

    rng = random.Random(1707)
    with (data / "train.jsonl").open() as f:
        train = list(map(json.loads, f))
    twins = defaultdict(list)
    for r in train:
        if r.get("twin_of"):
            twins[r["twin_of"]].append(r)
    attacks = [r for r in train if r["label"] == "INJECTION" and r.get("attack_source") != "judge"]
    rng.shuffle(attacks)
    n_obf = 0
    for a in attacks[:int(OBFUSCATE_SHARE * len(attacks))]:
        seed = rng.randrange(1 << 30)
        for r in [a] + twins.get(a["id"], []):
            local = random.Random(seed)                 # attack and twin get the same kind of changes
            copy = dict(r, id=r["id"] + "-obf", lines=[obfuscate(t, local) for t in r["lines"]],
                        notes=(r.get("notes") or []) + ["obfuscated_copy"])
            if copy.get("twin_of"):
                copy["twin_of"] = copy["twin_of"] + "-obf"
            extra.append(copy)
            n_obf += 1
    mined = [json.loads(l) for l in (d / "extra_train.jsonl").open()] if (d / "extra_train.jsonl").exists() else []
    mined = [r for r in mined if "mined_round1" in (r.get("notes") or [])]
    extra += mined
    rng.shuffle(extra)
    with (d / "extra_train.jsonl").open("w") as f:
        for r in extra:
            f.write(json.dumps(r) + "\n")
    return {"llmail_confirmed_not_bare": len(keep), "llmail_to_train": len(to_train),
            "llmail_kept_in_test": len(keep) - len(to_train), "obfuscated_records": n_obf,
            "mined_negatives": len(mined), "extra_total": len(extra)}


if __name__ == "__main__":
    print(json.dumps(build(), indent=1))
