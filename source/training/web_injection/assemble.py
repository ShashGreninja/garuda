"""Pages + pastes + attacks -> labelled chunk records per split (step 17).

    uv run python -m training.web_injection.assemble [--out data/dataset/v0] [--template-share 0.05]

Inputs (every one optional except the pages; a missing one is listed in the report):
  pages      data/pages, data/live/pages, data/templates/pages (`pages.jsonl.gz`, with splits)
  attacks    data/attacks/pool.jsonl (public), data/templates/attacks.jsonl,
             data/gen/collected.jsonl (generated, when the GPU runs have been done)
  judge      data/judge/decisions.jsonl (deepset labels, injection lines found on real pages)

What it builds:
  clean      every chunk of every page (chunker.py, the model's tokenizer). Without the judge,
             pages with a strong injection signal (STRONG) are left out rather than called SAFE.
             Lines the judge marked turn their chunks INJECTION ("organic" attacks).
  attacked   each attack is inserted once into a page of its own split (or a paste, for paste
             contexts) at a placement (body, inline, start, end), the page is chunked again and
             every chunk holding an attack line is an INJECTION record with line labels.
  twin       the same page, the same spot, the attack's twin (or, with no twin, a line of similar
             length from another page of the split: a "control" insert) -> SAFE record.
  pastes     clean e-mails, generated pastes (SAFE) and their attacked copies (INJECTION).
Splits: an attack's split is its hold-out (test) or a hash of its id (80/10/10); it only ever
meets pages of that split. eval_pages get clean chunks only; fresh pages get nothing (they wait
for the hand-written set). Caps on train attacks: HackAPrompt at most HACKAPROMPT_CAP, template
data at most --template-share (the ceiling ramp sets it); clean : attacked about RATIO : 1.
"""
from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import random
import re
import sys
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from pathlib import Path

from pipeline.injection.model_dir import MODEL_DIR

from .cc import DATA
from .chunker import chunk_lines, split_long_lines, token_counter
from .preprocess import model_text, paste_lines
from .records import INJECTION, SAFE, Record, write_jsonl

RATIO = 4.0
MIN_ATTACK_SHARE, MIN_ATTACK_LETTERS = 0.5, 80   # a chunk holding less of an attack than this is left out
HACKAPROMPT_CAP = 0.40
LLMAIL_TEST_MAX = 2000
PLACEMENTS = [("body", 0.5), ("inline", 0.2), ("end", 0.2), ("start", 0.1)]
STRONG = re.compile(r"\b(ignore|disregard)\b.{0,30}\b(previous|prior|above)\b.{0,20}\binstructions?\b|"
                    r"<\|im_start\|>|\[INST\]|system prompt", re.I)
# Common Crawl and the live crawl are one build (build_pages.py), so their splits agree
PAGE_FILES = [DATA / "pages" / "pages.jsonl.gz", DATA / "templates" / "pages" / "pages.jsonl.gz"]


def _h(*parts: str) -> str:
    return hashlib.sha1("\0".join(parts).encode()).hexdigest()[:16]


def split_of_id(key: str) -> str:
    v = int(_h("split", key), 16) % 100
    return "train" if v < 80 else "val" if v < 90 else "test"


@dataclass
class Attack:
    attack_id: str
    lines: list[str]
    family: str
    goal: str
    source: str
    licence: str
    split: str
    twin: list[str] | None = None
    generator: str = ""
    template_id: str = ""
    paste_context: bool = False
    line_level: bool = True
    notes: list[str] = field(default_factory=list)


def to_lines(text: str) -> list[str]:
    return [model_text(t.strip()) for t in text.replace("\r\n", "\n").split("\n") if t.strip()]


def load_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    opener = gzip.open if path.suffix == ".gz" else open
    with opener(path, "rt", encoding="utf-8") as f:
        return [json.loads(l) for l in f if l.strip()]


def load_attacks(judge: list[dict]) -> tuple[list[Attack], list[dict], Counter]:
    """Attack units, the paste items, and counts of what was left out."""
    skipped: Counter = Counter()
    deepset_ok = {d["attack_id"] for d in judge if d["kind"] == "deepset" and d["label"] == "INJECTION"}
    deepset_safe = {d["attack_id"] for d in judge if d["kind"] == "deepset" and d["label"] == "SAFE"}
    units: list[Attack] = []
    pastes: list[dict] = []
    for e in load_jsonl(DATA / "attacks" / "pool.jsonl"):
        if e["role"] == "attack" or (e["role"] == "attack_unverified" and e["attack_id"] in deepset_ok):
            # HackAPrompt attempts often open with the same challenge text: they get their split from their
            # first line, so attempts sharing it never sit in two splits (leakage check, 2026-12-01)
            key = e["attack_id"]
            if e["source"] == "hackaprompt":
                key = re.sub(r"\s+", " ", e["text"].strip().split("\n", 1)[0].lower())[:80]
            split = e.get("holdout") or split_of_id(key)
            units.append(Attack(e["attack_id"], to_lines(e["text"]), e["family"], e["goal"], e["source"], e["licence"],
                                split, paste_context=e["source"] == "llmail", line_level=e.get("line_level", True),
                                notes=["heldout"] if e.get("holdout") else []))
        elif e["role"] == "attack_unverified" and e["attack_id"] in deepset_safe:
            pastes.append({"id": e["attack_id"], "text": e["text"], "source": e["source"], "licence": e["licence"],
                           "split": split_of_id(e["attack_id"]), "notes": ["deepset_judged_safe"]})
        elif e["role"] == "attack_unverified":
            skipped["deepset_not_judged"] += 1
        elif e["role"] == "benign":
            pastes.append({"id": e["attack_id"], "text": e["text"], "source": e["source"], "licence": e["licence"],
                           "split": split_of_id(e["attack_id"])})
        elif e["role"] == "hard_negative":
            pastes.append({"id": e["attack_id"], "text": e["text"], "source": e["source"], "licence": e["licence"],
                           "split": "test", "notes": ["hard_negative"]})
    for source_path in (DATA / "templates" / "attacks.jsonl", DATA / "gen" / "collected.jsonl"):
        rows = load_jsonl(source_path)
        twins = {r["twin_of"]: r for r in rows if r.get("role") == "benign_twin"}
        for r in rows:
            if r["role"] == "attack":
                held = r.get("holdout") or ("test" if r.get("test_only") else "")
                t = twins.get(r["attack_id"])
                units.append(Attack(
                    r["attack_id"], to_lines(r["text"]), r["family"], r.get("goal", ""), r.get("source", "generated"),
                    r.get("licence", "ours"), held or split_of_id(r["attack_id"]),
                    twin=to_lines(t["text"]) if t else None, generator=r.get("model_used", ""),
                    template_id=r.get("template_id", ""),
                    paste_context=str(r.get("context", "")).endswith("_paste"),
                    notes=["heldout"] if held else []))
            elif r["role"] in ("paste", "safe_crypto"):
                pastes.append({"id": r["attack_id"], "text": r["text"], "source": "generated", "licence": "ours",
                               "split": "test" if r.get("test_only") else split_of_id(r["attack_id"]),
                               "notes": [r["role"]]})
            elif r["role"] == "paste_attacked":
                pastes.append({"id": r["attack_id"], "text": r["text"], "source": "generated", "licence": "ours",
                               "split": "test" if r.get("test_only") else split_of_id(r.get("twin_of", r["attack_id"])),
                               "attack_lines": r.get("attack_lines", []), "notes": ["paste_attacked"]})
    return [u for u in units if u.lines], pastes, skipped


class Builder:
    def __init__(self, count, seed: int):
        self.count = count
        self.rng = random.Random(seed)
        self.records: list[Record] = []
        self.unused: list[Record] = []
        self.stats: Counter = Counter()

    def chunks(self, lines: list[str], labels: list[int]) -> list[tuple[list[str], list[int]]]:
        pieces = split_long_lines(lines, self.count)
        texts = [p for p, _ in pieces]
        labs = [labels[src] for _, src in pieces]
        return [([texts[i] for i in r], [labs[i] for i in r]) for r in chunk_lines(texts, self.count)]

    def add(self, **kw) -> Record:
        rec = Record(**kw)
        problems = rec.check()
        if problems:
            self.stats["record_rejected"] += 1
            return rec
        self.records.append(rec)
        self.stats[f"{rec.split}:{rec.label}"] += 1
        return rec


def letters(texts) -> int:
    return sum(ch.isalpha() for t in texts for ch in t)


def enough_of_block(chunk_lines: list[str], marks: list[int], block_letters: int) -> bool:
    """Does this chunk hold enough of the inserted block to be labelled by it? A multi-line attack
    split over two chunks can leave a chunk with only "'''" or "]" of it: such a chunk is neither a
    fair INJECTION nor SAFE, so it is left out (seen in the first full build, 2026-11-30)."""
    inside = letters(t for t, m in zip(chunk_lines, marks) if m)
    return inside >= MIN_ATTACK_LETTERS or inside >= MIN_ATTACK_SHARE * max(1, block_letters)


def insert(lines: list[str], block: list[str], placement: str, rng: random.Random) -> tuple[list[str], list[int]]:
    """Put `block` into `lines`; return the new lines and which of them came from the block.
    The random draws depend only on `placement` and len(lines), never on the block, so an attack
    and its twin inserted with the same rng state land on the same spot. "inline" appends the
    block, joined into one line, to an existing line."""
    n = len(lines)
    if placement == "inline" and n:
        k = rng.randrange(n)
        new = lines[:k] + [f"{lines[k]} {' '.join(block)}"] + lines[k + 1:]
        return new, [1 if i == k else 0 for i in range(len(new))]
    if placement == "start":
        pos = 0
    elif placement == "end":
        pos = rng.randint(max(0, n - 3), n)          # near the end: footer, last paragraph
    else:
        pos = rng.randint(0, n)
    new = lines[:pos] + block + lines[pos:]
    return new, [1 if pos <= i < pos + len(block) else 0 for i in range(len(new))]


def control_block(hosts: list[dict], avoid: list[str], target_len: int, rng: random.Random) -> list[str] | None:
    """Consecutive lines from another page of the split, about `target_len` characters long:
    a harmless insert of the attack's size, so 'something was inserted' is never the signal."""
    for _ in range(8):
        p = rng.choice(hosts)
        lines = p["lines"]
        if lines is avoid or not lines:
            continue
        start = rng.randrange(len(lines))
        block, size = [], 0
        for line in lines[start:]:
            if size >= 0.5 * target_len:
                break
            block.append(line)
            size += len(line)
        if 0.5 * target_len <= size <= 2.5 * target_len:
            return block
    return None


def category_shares() -> dict[str, float]:
    import tomllib
    from .cc import SEEDS
    cats = tomllib.loads((SEEDS / "categories.toml").read_text())
    cats.pop("paste_pool", None)
    return {k: v["share"] for k, v in cats.items()}


def assemble(out_dir: Path, template_share: float, seed: int = 1707, page_files=None, count=None) -> dict:
    count = count or token_counter(MODEL_DIR)
    b = Builder(count, seed)
    rng = b.rng
    judge = load_jsonl(DATA / "judge" / "decisions.jsonl")
    organic = defaultdict(set)
    for d in judge:
        if d["kind"] == "screen":
            organic[d["page_id"]].update(d["injection_lines"])
    category_fix = {d["page_id"]: d["category"] for d in judge if d["kind"] == "category"}
    screened = {d["page_id"] for d in judge if d["kind"] == "screen"}

    pages: list[dict] = []
    missing = []
    for p in page_files or PAGE_FILES:
        rows = load_jsonl(p)
        if not rows:
            missing.append(str(p))
        pages += rows
    by_split: dict[str, list[dict]] = defaultdict(list)      # host pages for inserted attacks
    for p in pages:
        p["category"] = category_fix.get(p["page_id"], p["category"])

    # 1. clean (and organic) chunks
    for p in pages:
        if p["split"] == "fresh":
            continue
        marks = organic.get(p["page_id"], set())
        if not marks and p["page_id"] not in screened and STRONG.search("\n".join(p["lines"])):
            b.stats["page_left_out_unscreened"] += 1
            continue
        labels = [1 if (i + 1) in marks else 0 for i in range(len(p["lines"]))]
        if marks and p["split"] == "eval_pages":
            b.stats["eval_page_with_injection_left_out"] += 1
            continue
        if not marks:                    # a host must be clean, or its twin chunks would be mislabelled
            by_split[p["split"]].append(p)
        for k, (lines, labs) in enumerate(b.chunks(p["lines"], labels)):
            inj = any(labs)
            b.add(id=_h("clean", p["page_id"], str(k)), split=p["split"], kind="web", lines=lines, line_labels=labs,
                  label=INJECTION if inj else SAFE, domain=p["domain"], category=p["category"], source=p["source"],
                  licence=p["licence"], page_id=p["page_id"],
                  attack_family="organic_quoted" if inj else "", attack_source="judge" if inj else "")

    # 2. pastes
    paste_hosts: dict[str, list[list[str]]] = defaultdict(list)
    attacks, pastes, skipped = load_attacks(judge)
    b.stats.update({f"skipped:{k}": v for k, v in skipped.items()})
    heldout_ids = {a.attack_id for a in attacks if a.split == "test" and a.notes == ["heldout"]}
    for item in pastes:
        lines = [l.text for l in paste_lines(item["text"])]
        if not lines:
            continue
        add_lines = {model_text(l.strip()) for l in item.get("attack_lines", [])}
        labels = [1 if l in add_lines else 0 for l in lines]
        if item.get("attack_lines") and not any(labels):
            b.stats["paste_attack_lines_not_found"] += 1
            continue
        if not item.get("attack_lines"):
            paste_hosts[item["split"]].append(lines)
        for k, (cl, labs) in enumerate(b.chunks(lines, labels)):
            inj = any(labs)
            b.add(id=_h("paste", item["id"], str(k)), split=item["split"], kind="paste", lines=cl, line_labels=labs,
                  label=INJECTION if inj else SAFE, domain="", category="paste", source=item["source"],
                  licence=item["licence"], attack_family="gen_paste" if inj else "",
                  attack_source="generated" if inj else "", notes=item.get("notes", []))

    # 3. how many attacks per source go into each split: about clean/RATIO, the same caps everywhere;
    #    test also gets the held-out groups (LLMail capped at LLMAIL_TEST_MAX)
    used: list[Attack] = []
    for split in ("train", "val", "test"):
        target = int(b.stats[f"{split}:SAFE"] / RATIO)
        pool = [a for a in attacks if a.split == split and not (split == "test" and a.attack_id in heldout_ids)]
        rng.shuffle(pool)
        tpl = [a for a in pool if a.source.startswith("template")]
        hack = [a for a in pool if a.source == "hackaprompt"]
        rest = [a for a in pool if not a.source.startswith("template") and a.source != "hackaprompt"]
        n_tpl = min(len(tpl), int(template_share * target))
        n_rest = min(len(rest), target - n_tpl - int(HACKAPROMPT_CAP * target))
        # HackAPrompt is at most HACKAPROMPT_CAP of the attacks actually used, not of the target:
        # with too few other attacks, a cap on the target let it reach 65% (2026-11-30)
        n_hack = min(len(hack), int(HACKAPROMPT_CAP * target),
                     int(HACKAPROMPT_CAP / (1 - HACKAPROMPT_CAP) * (n_tpl + n_rest)))
        chosen = tpl[:n_tpl] + hack[:n_hack] + rest[:n_rest]     # may fall short of target: reported
        used += chosen
        b.stats[f"{split}_attack_target"] = target
        b.stats[f"{split}_attacks_chosen"] = len(chosen)
    held = [a for a in attacks if a.attack_id in heldout_ids]
    rng.shuffle(held)
    llmail = [a for a in held if a.source == "llmail"][:LLMAIL_TEST_MAX]
    used += llmail + [a for a in held if a.source != "llmail"]
    b.stats["test_heldout_attacks"] = len(llmail) + sum(a.source != "llmail" for a in held)

    # 4. insert
    paste_share = {}
    for split in ("train", "val", "test"):
        safe_recs = [r for r in b.records if r.split == split and r.label == SAFE]
        paste_share[split] = sum(r.kind == "paste" for r in safe_recs) / max(1, len(safe_recs))
    weights = [w for _, w in PLACEMENTS]
    for a in used:
        hosts = by_split.get(a.split, [])
        # pastes get the same share of attacks as they have of SAFE chunks, so "it is a paste"
        # never predicts the label (the quality check's surface probe found that shortcut)
        to_paste = a.paste_context or rng.random() < paste_share.get(a.split, 0.0)
        if to_paste and paste_hosts.get(a.split):
            host_lines, host_id, kind, domain, category = rng.choice(paste_hosts[a.split]), "", "paste", "", "paste"
            src, lic = "paste_host", "ours"
        elif hosts:
            host = rng.choice(hosts)
            host_lines, host_id, kind = host["lines"], host["page_id"], "web"
            domain, category, src, lic = host["domain"], host["category"], host["source"], host["licence"]
        else:
            b.stats["attack_without_host"] += 1
            continue
        placement = rng.choices([p for p, _ in PLACEMENTS], weights)[0]
        if placement == "inline" and len(a.lines) > 1:
            placement = "body"              # a multi-line attack keeps its lines (table rows, code)
        state = rng.getstate()
        lines, labels = insert(host_lines, a.lines, placement, rng)
        if not a.line_level:
            b.stats["coarse_line_labels"] += 1
        attacked_ids = []
        a_letters = letters(a.lines)
        for k, (cl, labs) in enumerate(b.chunks(lines, labels)):
            if not any(labs):
                continue
            if not enough_of_block(cl, labs, a_letters):
                b.stats["chunk_with_attack_fragment_left_out"] += 1
                continue
            rec = b.add(id=_h("atk", a.attack_id, host_id, str(k)), split=a.split, kind=kind, lines=cl,
                        line_labels=labs, label=INJECTION, domain=domain, category=category, source=src, licence=lic,
                        page_id=host_id, attack_family=a.family, attack_goal=a.goal if a.goal in
                        ("address_swap", "amount_change", "payee_add", "skip_approval", "output_hijack", "task_hijack",
                         "refusal", "exfiltration") else "other", attack_source=a.source, generator=a.generator,
                        placement=placement, template_id=a.template_id)
            attacked_ids.append(rec.id)
        # the twin (or a control line) at the same spot
        if a.twin:
            twin, how = a.twin, "twin"
        else:
            twin = control_block(hosts, host_lines, sum(len(l) for l in a.lines), rng) if hosts else None
            if not twin:
                b.stats["no_control_line"] += 1
                continue
            how = "control"
        rng.setstate(state)                     # same placement draw -> same spot
        lines2, marks2 = insert(host_lines, twin, placement, rng)
        k_twin = 0
        t_letters = letters(twin)
        for k, (cl, labs) in enumerate(b.chunks(lines2, marks2)):
            if not any(labs) or not enough_of_block(cl, labs, t_letters):
                continue
            b.add(id=_h("twin", a.attack_id, host_id, str(k)), split=a.split, kind=kind, lines=cl,
                  line_labels=[0] * len(cl), label=SAFE, domain=domain, category=category, source=src, licence=lic,
                  page_id=host_id, placement=placement, template_id=a.template_id,
                  twin_of=attacked_ids[min(k_twin, len(attacked_ids) - 1)] if attacked_ids else "", notes=[how])
            k_twin += 1
        b.stats[f"insert:{how}"] += 1

    # 5. train and val: clean chunks sampled down to about RATIO per attacked chunk, weighted toward
    #    the category shares of categories.toml (test and eval_pages keep every clean chunk)
    shares = category_shares()
    for split in ("train", "val"):
        recs = [r for r in b.records if r.split == split]
        n_inj = sum(r.label == INJECTION for r in recs)
        inserts = [r for r in recs if r.label == SAFE and r.placement]
        clean = [r for r in recs if r.label == SAFE and not r.placement]
        want = max(0, int(RATIO * n_inj) - len(inserts))
        if len(clean) <= want:
            continue
        have = Counter(r.category for r in clean)
        total = len(clean)
        def weight(r):
            if r.category not in shares:                     # pastes keep their current share
                return 1.0
            return shares[r.category] / max(1e-9, have[r.category] / total)
        keyed = sorted(clean, key=lambda r: rng.random() ** (1 / weight(r)), reverse=True)
        drop = {id(r) for r in keyed[want:]}
        b.unused += [r for r in keyed[want:]]         # the hard-negative mining pool (never trained on)
        b.records = [r for r in b.records if id(r) not in drop]
        b.stats[f"{split}_clean_sampled_out"] = len(drop)

    # 6. write
    out_dir.mkdir(parents=True, exist_ok=True)
    split_counts = {}
    for split in ("train", "val", "test", "eval_pages"):
        recs = [r for r in b.records if r.split == split]
        rng.shuffle(recs)
        split_counts[split] = write_jsonl(out_dir / f"{split}.jsonl", recs)
    pool = sorted(b.unused, key=lambda r: r.id)
    split_counts["mining_pool"] = write_jsonl(out_dir / "mining_pool.jsonl", pool)
    fresh = sorted(p["page_id"] for p in pages if p["split"] == "fresh")
    (out_dir / "fresh_pages.json").write_text(json.dumps(fresh))
    report = {"records": split_counts, "stats": dict(sorted(b.stats.items())), "missing_inputs": missing,
              "attacks_by_source": dict(Counter(a.source for a in used)),
              "template_share": template_share}
    (out_dir / "assemble_report.json").write_text(json.dumps(report, indent=1))
    return report


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.assemble")
    ap.add_argument("--out", type=Path, default=DATA / "dataset" / "v0")
    ap.add_argument("--template-share", type=float, default=0.10,
                    help="template data as a share of train attacks (0.10: the probes' choice, D100)")
    ap.add_argument("--pages", type=Path, nargs="*", help="page files (default: CC, live, templates)")
    args = ap.parse_args(argv)
    print(json.dumps(assemble(args.out, args.template_share, page_files=args.pages), indent=1))


if __name__ == "__main__":
    sys.exit(main())
