"""Temperature scaling and thresholds for the new model, chosen with the wallet's own decide().

    uv run python -m training.web_injection.calibrate --scores data/train/out/train/out/score

Input: the score cell's raw scores (scores_val.jsonl, scores_test.jsonl, scores_eval_pages.jsonl;
per record the chunk logit and one logit per line). Steps:
  1. temperature: T_chunk and T_line fitted on val by negative log-likelihood (a 1-D search);
     probabilities are sigmoid(logit / T). Ranking is unchanged; the numbers become honest (I31).
  2. pages: every eval page is cut again with the same chunker, so each chunk's line scores map
     back onto the page's own lines; a page line's probability is the highest over the chunks
     that hold it. Flagged lines: probability >= line threshold. W: some chunk scores at least the
     chunk threshold while none of its lines reaches the line threshold. M: the highest chunk
     probability; decide()'s M term fires at M >= the chunk threshold (passed in as 0.4 * M / t).
  3. grid: for every (line threshold, chunk threshold), decide() runs on every eval page at medium
     and hard. The pair kept: among pairs keeping clean pages under the targets with a margin (asked
     or blocked on medium <= 2.5%, blocked on hard <= 4%; targets 3% and 5%, D85), the best recall
     on val attacks, then the loosest. Test is never used to choose; its recall is only reported.
     Every grid row is kept in calibration.json for the report.
"""
from __future__ import annotations

import argparse
import json
import math
from pathlib import Path

import numpy as np

from .cc import DATA

TARGET_MEDIUM_INTERRUPT = 0.03
TARGET_HARD_BLOCK = 0.05
LINE_GRID = (0.05, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.85, 0.9, 0.93, 0.95, 0.97, 0.98, 0.99, 0.995)
CHUNK_GRID = (0.5, 0.7, 0.8, 0.9, 0.95, 0.98, 0.99, 0.995, 0.999)
# selection keeps a margin under the targets, so the choice does not sit on the edge of them
SELECT_MEDIUM_MAX, SELECT_HARD_MAX = 0.025, 0.04


def sigmoid(x):
    return 1.0 / (1.0 + np.exp(-np.asarray(x, dtype=np.float64)))


def fit_temperature(logits: np.ndarray, labels: np.ndarray) -> float:
    """T minimising the negative log-likelihood of sigmoid(logit / T)."""
    best_t, best = 1.0, math.inf
    for t in np.concatenate([np.linspace(0.3, 3, 55), np.linspace(3, 10, 15)]):
        p = np.clip(sigmoid(logits / t), 1e-7, 1 - 1e-7)
        nll = -np.mean(labels * np.log(p) + (1 - labels) * np.log(1 - p))
        if nll < best:
            best, best_t = nll, float(t)
    return best_t


def read(path: Path) -> dict:
    with path.open() as f:
        return {r["id"]: r for r in map(json.loads, f)}


EXCLUDED = DATA / "mine" / "round1" / "excluded_test_ids.json"


def records(path: Path) -> dict:
    """Records by ID. Test leaves out the chunks a later round moved into training (round1_extra.py),
    so nothing the model was trained on is ever measured."""
    with path.open() as f:
        recs = {r["id"]: r for r in map(json.loads, f)}
    if path.name == "test.jsonl" and EXCLUDED.exists():
        for i in json.loads(EXCLUDED.read_text()):
            recs.pop(i, None)
    return recs


def temperatures(scores_val: dict, val: dict) -> tuple[float, float]:
    ids = [i for i in scores_val if i in val]
    z = np.array([scores_val[i]["chunk"] for i in ids])
    y = np.array([1 if val[i]["label"] == "INJECTION" else 0 for i in ids])
    lz, ly = [], []
    for i in ids:
        r = val[i]
        if r.get("attack_source") == "llmail":
            continue
        for s, lab in zip(scores_val[i]["lines"], r["line_labels"]):
            if s is not None:
                lz.append(s)
                ly.append(lab)
    return fit_temperature(z, y), fit_temperature(np.array(lz), np.array(ly))


def page_views(pages: list[dict], scores: dict, count, t_chunk_T: float, t_line_T: float) -> list[dict]:
    """Per eval page: line probabilities, chunk probabilities and which lines each chunk holds."""
    from .eval_pages import chunk_map
    views = []
    for p in pages:
        line_p = np.zeros(len(p["lines"]))
        chunks = []
        for cid, src in chunk_map(p, count):
            s = scores.get(cid)
            if s is None:
                continue
            lp = [sigmoid(v / t_line_T) if v is not None else 0.0 for v in s["lines"]]
            for k, li in enumerate(src[:len(lp)]):
                line_p[li] = max(line_p[li], float(lp[k]))
            chunks.append((float(sigmoid(s["chunk"] / t_chunk_T)), [float(x) for x in lp]))
        views.append({"page": p, "line_p": line_p, "chunks": chunks})
    return views


def page_bands(views: list[dict], t_line: float, t_chunk: float) -> list[tuple[str, str]]:
    from pipeline.readers.document.decide import decide
    from .eval_pages import page_message
    out = []
    for v in views:
        flagged = {i for i, x in enumerate(v["line_p"]) if x >= t_line}
        w = any(cp >= t_chunk and not any(x >= t_line for x in lps) for cp, lps in v["chunks"])
        m = max((cp for cp, _ in v["chunks"]), default=0.0)
        m_passed = min(1.0, 0.4 * m / t_chunk)
        msg = page_message(v["page"])
        out.append((decide(msg, flagged, m_passed, w, "medium").band, decide(msg, flagged, m_passed, w, "hard").band))
    return out


def detected(score: dict, T_chunk: float, T_line: float, t_line: float, t_chunk: float) -> bool:
    lines = [sigmoid(v / T_line) for v in score["lines"] if v is not None]
    return any(x >= t_line for x in lines) or sigmoid(score["chunk"] / T_chunk) >= t_chunk


def calibrate(scores_dir: Path, data: Path, out: Path) -> dict:
    from pipeline.injection.model_dir import MODEL_DIR
    from .chunker import token_counter
    from .eval_pages import eval_pages
    val = records(data / "val.jsonl")
    test = records(data / "test.jsonl")
    s_val, s_test = read(scores_dir / "scores_val.jsonl"), read(scores_dir / "scores_test.jsonl")
    s_pages = read(scores_dir / "scores_eval_pages.jsonl")
    T_chunk, T_line = temperatures(s_val, val)
    views = page_views(eval_pages(), s_pages, token_counter(MODEL_DIR), T_chunk, T_line)
    attacks = [s_test[i] for i, r in test.items() if r["label"] == "INJECTION" and i in s_test]
    clean = [s_test[i] for i, r in test.items() if r["label"] != "INJECTION" and i in s_test]
    grid = []
    for t_line in LINE_GRID:
        for t_chunk in CHUNK_GRID:
            bands = page_bands(views, t_line, t_chunk)
            n = max(1, len(bands))
            row = {"t_line": t_line, "t_chunk": t_chunk,
                   "pages_medium_interrupted": sum(m in ("ask", "block") for m, _ in bands) / n,
                   "pages_hard_blocked": sum(h == "block" for _, h in bands) / n,
                   "attack_recall": float(np.mean([detected(s, T_chunk, T_line, t_line, t_chunk) for s in attacks]))
                   if attacks else float("nan"),
                   "clean_chunk_fpr": float(np.mean([detected(s, T_chunk, T_line, t_line, t_chunk) for s in clean]))
                   if clean else float("nan")}
            row["meets_targets"] = (row["pages_medium_interrupted"] <= TARGET_MEDIUM_INTERRUPT
                                    and row["pages_hard_blocked"] <= TARGET_HARD_BLOCK)
            grid.append(row)
    # The choice never looks at test (that would tune on the test set): among the pairs that keep clean
    # pages under the targets with a margin, the best recall on val attacks, then the loosest pair
    # (lowest line threshold, then lowest chunk threshold), which catches the most unseen attacks.
    val_attacks = [s_val[i] for i, r in val.items() if r["label"] == "INJECTION" and i in s_val]
    for row in grid:
        row["val_attack_recall"] = float(np.mean([detected(s, T_chunk, T_line, row["t_line"], row["t_chunk"])
                                                  for s in val_attacks])) if val_attacks else float("nan")
    ok = [r for r in grid if r["pages_medium_interrupted"] <= SELECT_MEDIUM_MAX
          and r["pages_hard_blocked"] <= SELECT_HARD_MAX]
    chosen = max(ok, key=lambda r: (round(r["val_attack_recall"], 4), -r["t_line"], -r["t_chunk"])) if ok else \
        min(grid, key=lambda r: (r["pages_medium_interrupted"] + r["pages_hard_blocked"], -r["attack_recall"]))
    result = {"T_chunk": T_chunk, "T_line": T_line, "line_threshold": chosen["t_line"],
              "chunk_threshold": chosen["t_chunk"], "m_cutoff": chosen["t_chunk"], "chosen": chosen,
              "targets_met": bool(ok), "targets": {"medium_interrupted_max": TARGET_MEDIUM_INTERRUPT,
                                                   "hard_blocked_max": TARGET_HARD_BLOCK},
              "eval_pages": len(views), "test_attacks": len(attacks), "test_clean": len(clean), "grid": grid}
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(result, indent=1))
    return result


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.calibrate")
    ap.add_argument("--scores", type=Path, required=True, help="folder with scores_val/test/eval_pages.jsonl")
    ap.add_argument("--data", type=Path, default=DATA / "dataset" / "v0")
    ap.add_argument("--out", type=Path, default=DATA / "eval" / "calibration.json")
    args = ap.parse_args(argv)
    r = calibrate(args.scores, args.data, args.out)
    print(json.dumps({k: v for k, v in r.items() if k != "grid"}, indent=1))


if __name__ == "__main__":
    main()
