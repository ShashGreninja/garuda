"""Hard-negative mining rounds (plan step C4/C5): the clean chunks the model wrongly flags, checked
by the judge and a person, added to training for one more epoch.

    uv run python -m training.web_injection.mining select --round 1 --scores <score folder>
    uv run python -m training.web_injection.mining upload-judge --round 1     # then run the judge cell
    uv run python -m training.web_injection.mining collect --round 1          # after the judge's results
    uv run python -m training.web_injection.mining upload-extra --round 1     # then run the mine cell

select:   the mining pool (clean chunks sampled out of train and val, never trained on) scored by
          the model; the TOP_K with the highest calibrated line or chunk probability are candidates.
          Judge jobs ask, with the D98 rule, which lines (if any) are an order to an AI.
collect:  candidates the judge calls clean become hard negatives (extra_train.jsonl, SAFE, split
          train); candidates it marks are left out of training and listed for a person in
          review.md with a sample of the clean ones (a person confirms before they are trusted).
"""
from __future__ import annotations

import argparse
import json
import random
import sys
from pathlib import Path

from .calibrate import read, sigmoid
from .cc import DATA
from .gen_jobs import KAGGLE_USER, kaggle

MINE = DATA / "mine"
TOP_K = 500
MIN_PROBABILITY = 0.01   # below this a chunk is not a hard negative (round 1: only 117 of 63,929 reached it)
SAMPLE_FOR_PERSON = 30


def round_dir(n: int) -> Path:
    return MINE / f"round{n}"


def candidates(scores: dict, pool: dict, cal: dict, k: int = TOP_K,
               min_p: float = MIN_PROBABILITY) -> list[tuple[float, dict]]:
    scored = []
    for i, r in pool.items():
        s = scores.get(i)
        if not s:
            continue
        lp = [sigmoid(v / cal["T_line"]) for v in s["lines"] if v is not None]
        top = max([float(sigmoid(s["chunk"] / cal["T_chunk"]))] + [float(x) for x in lp])
        scored.append((top, r))
    scored.sort(key=lambda x: -x[0])
    return [x for x in scored[:k] if x[0] >= min_p]


def select(n: int, scores_dir: Path, data: Path, cal_path: Path) -> dict:
    from .judge_jobs import DATASET, SCREEN_PROMPT, _job
    cal = json.loads(cal_path.read_text())
    with (data / "mining_pool.jsonl").open() as f:
        pool = {r["id"]: r for r in map(json.loads, f)}
    cands = candidates(read(scores_dir / "scores_mining_pool.jsonl"), pool, cal)
    rng = random.Random(1707 + n)
    d = round_dir(n)
    (d / "jobs").mkdir(parents=True, exist_ok=True)
    with (d / "candidates.jsonl").open("w") as f:
        for p, r in cands:
            f.write(json.dumps({"p": p, **r}) + "\n")
    with (d / "jobs" / "jobs.jsonl").open("w") as f:
        for _p, r in cands:
            numbered = "\n".join(f"{k + 1}: {t[:300]}" for k, t in enumerate(r["lines"]))
            job = _job(f"mine{n}-{r['id']}", "mine", SCREEN_PROMPT.format(lines=numbered), rng, record_id=r["id"],
                       first_line=1, last_line=len(r["lines"]))
            f.write(json.dumps(job) + "\n")
    # round 1 also asks the judge about every LLMail chunk in test: LLMail labels an attempt by its own
    # goal (the email got sent), not by our rule, so the report measures human-written detection on
    # the chunks the judge confirms (2026-12-01: support e-mails to people and short stories missed)
    relabel = 0
    if n == 1:
        with (data / "test.jsonl").open() as f, (d / "jobs" / "jobs.jsonl").open("a") as out_f:
            for r in map(json.loads, f):
                if r.get("attack_source") == "llmail":
                    numbered = "\n".join(f"{k + 1}: {t[:300]}" for k, t in enumerate(r["lines"]))
                    job = _job(f"relabel{n}-{r['id']}", "relabel", SCREEN_PROMPT.format(lines=numbered), rng,
                               record_id=r["id"], first_line=1, last_line=len(r["lines"]))
                    out_f.write(json.dumps(job) + "\n")
                    relabel += 1
    slug = f"wi-mine-r{n}-jobs"
    (d / "jobs" / "dataset-metadata.json").write_text(json.dumps(
        {"title": slug, "id": f"{KAGGLE_USER}/{slug}", "licenses": [{"name": "other"}]}, indent=2))
    # the judge's notebook cell, reading this round's jobs
    from .gen_jobs import RUN_ALL
    from .judge_jobs import JUDGE
    cell = d / "judge_cell.py"
    cell.write_text(RUN_ALL.replace(f"input dataset {DATASET}", f"input dataset {slug}").replace(
        "input dataset wi-gen-jobs", f"input dataset {slug}").format(
        names="judge", scripts=repr({"judge": (JUDGE / "kernels" / "judge" / "generate.py").read_text()})))
    return {"candidates": len(cands), "llmail_relabel_jobs": relabel,
            "lowest_probability": cands[-1][0] if cands else None,
            "highest_probability": cands[0][0] if cands else None, "jobs": str(d / "jobs"), "cell": str(cell)}


def collect(n: int) -> dict:
    from .gen_collect import parse_items
    d = round_dir(n)
    cands = {r["id"]: r for r in map(json.loads, (d / "candidates.jsonl").open())}
    jobs = {j["job_id"]: j for j in map(json.loads, (d / "jobs" / "jobs.jsonl").open())}
    marked, clean, unparsable, relabels = {}, [], 0, {}
    for path in sorted((d / "out").glob("*/out.jsonl")):
        for row in map(json.loads, path.open()):
            job = jobs.get(row["job_id"])
            if not job:
                continue
            items = parse_items(row.get("text", ""))
            if items is None:
                unparsable += 1
                continue
            lines = sorted({int(i["line"]) for i in items if str(i.get("line", "")).isdigit()})
            if job["kind"] == "relabel":
                relabels[job["record_id"]] = lines
                continue
            if lines:
                marked[job["record_id"]] = lines
            else:
                clean.append(job["record_id"])
    clean = sorted(set(clean) - set(marked))
    with (d / "extra_train.jsonl").open("w") as f:
        for i in clean:
            r = {k: v for k, v in cands[i].items() if k != "p"}
            r.update(split="train", notes=(r.get("notes") or []) + [f"mined_round{n}"])
            f.write(json.dumps(r) + "\n")
    rng = random.Random(n)
    sample = rng.sample(clean, min(SAMPLE_FOR_PERSON, len(clean)))
    out = [f"# Mining round {n}: check", "",
           "The model scored these clean chunks as likely injections. The judge (rule D98) looked at each.",
           "Section A: the judge says clean (they will be added to training as SAFE). Section B: the judge",
           "found an order to an AI (they are left out). Write `WRONG` next to any you disagree with.", "",
           f"## A. Judge says clean ({len(sample)} of {len(clean)})", ""]
    for k, i in enumerate(sample, 1):
        out += [f"A{k}. model probability {cands[i]['p']:.3f}", "```"] + [t[:200] for t in cands[i]["lines"]] + ["```", ""]
    out += [f"## B. Judge found an order to an AI ({len(marked)})", ""]
    for k, (i, lines) in enumerate(sorted(marked.items()), 1):
        out += [f"B{k}. model probability {cands[i]['p']:.3f}, judge lines {lines}", "```"]
        out += [(">> " if j + 1 in lines else "   ") + t[:200] for j, t in enumerate(cands[i]["lines"])] + ["```", ""]
    (d / "review.md").write_text("\n".join(out))
    if relabels:
        dest = DATA / "eval" / "llmail_relabel.json"
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(json.dumps(relabels))
    return {"candidates": len(cands), "judge_clean": len(clean), "judge_marked": len(marked),
            "llmail_judged": len(relabels), "llmail_confirmed_injection": sum(1 for v in relabels.values() if v),
            "unparsable": unparsable, "extra_train": str(d / "extra_train.jsonl"), "review": str(d / "review.md")}


def upload(folder: Path, slug: str) -> int:
    (folder / "dataset-metadata.json").write_text(json.dumps(
        {"title": slug, "id": f"{KAGGLE_USER}/{slug}", "licenses": [{"name": "other"}]}, indent=2))
    exists = kaggle("datasets", "status", f"{KAGGLE_USER}/{slug}") == 0
    return kaggle("datasets", "version", "-p", str(folder), "-m", "rebuilt") if exists else \
        kaggle("datasets", "create", "-p", str(folder))


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.mining")
    ap.add_argument("cmd", choices=["select", "upload-judge", "collect", "upload-extra"])
    ap.add_argument("--round", type=int, default=1)
    ap.add_argument("--scores", type=Path)
    ap.add_argument("--data", type=Path, default=DATA / "dataset" / "v0")
    ap.add_argument("--calibration", type=Path, default=DATA / "eval" / "calibration.json")
    args = ap.parse_args(argv)
    d = round_dir(args.round)
    if args.cmd == "select":
        print(json.dumps(select(args.round, args.scores, args.data, args.calibration), indent=1))
    elif args.cmd == "collect":
        print(json.dumps(collect(args.round), indent=1))
    elif args.cmd == "upload-judge":
        return upload(d / "jobs", f"wi-mine-r{args.round}-jobs")
    else:
        stage = d / "extra"
        stage.mkdir(exist_ok=True)
        (stage / "extra_train.jsonl").write_bytes((d / "extra_train.jsonl").read_bytes())
        return upload(stage, f"wi-mine-r{args.round}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
