"""Train, probe and score the web model. One script, run on Kaggle by torchrun (both T4s).

    torchrun --nproc_per_node 2 -m training.web_injection.trainer --config run.json

`mode` in the config:
  train  full fine-tune (D94 A1): fp16 autocast with a gradient scaler (T4s have no bf16), AdamW
         with separate learning rates for the encoder and the new heads, linear warm-up and decay,
         label smoothing; the best checkpoint is kept by recall at 1% chunk false positives on val
         (not AUC: v3.3 had AUC 0.9999 and still flagged ordinary web text)
  probe  the template ceiling probe (PLAN section 3): a fixed-size subset of train with templates
         at `probe_template_share` of its attacks, 1 epoch, then seen-family recall, held-out-family
         recall and the false positives on template twins
  score  raw scores for the given files (calibration, thresholds and the report are done on the
         laptop with the wallet's own decide.py)

Inputs are local folders: the dataset (train/val/test/eval_pages .jsonl, records.py format) and
the encoder (the base model's folder: config, weights, tokenizer). If it holds a remap.npy (a
shrunk vocabulary, prune_vocab.py) the tokenizer's IDs go through it; the vocabulary is not shrunk
for now (D97), so there is none.
"""
from __future__ import annotations

import argparse
import bisect
import functools
import json
import math
import os
import random
import time
from pathlib import Path

import numpy as np
import torch
import torch.nn.functional as F

from .model import LineChunkModel

DEFAULTS = {
    "mode": "train", "seed": 1707, "max_len": 512, "epochs": 3, "batch_per_gpu": 16, "grad_accum": 1,
    "lr_encoder": 3e-5, "lr_heads": 1e-4, "warmup": 0.06, "weight_decay": 0.01, "label_smoothing": 0.05,
    "line_weight": 1.0, "dropout": 0.1, "eval_every": 1000, "fpr_target": 0.01, "select_fpr": 0.001,
    "probe_size": 10000, "probe_attacks": 2000, "probe_template_share": 0.05,
    "heldout_template_families": ["tpl_conditional", "tpl_fake_tool"],
    "extra_train": [], "init_checkpoint": "", "score_files": [], "hf_repo": "", "run_name": "run",
}
COARSE_SOURCES = {"llmail"}          # whole-text attacks: their line labels are not used


def log(*a):
    if int(os.environ.get("RANK", "0")) == 0:
        print(time.strftime("%H:%M:%S"), *a, flush=True)


def read_jsonl(path) -> list[dict]:
    with open(path, encoding="utf-8") as f:
        return [json.loads(l) for l in f if l.strip()]


# --- encoding ----------------------------------------------------------------------------------

class Encoder:
    def __init__(self, model_dir, max_len: int):
        from transformers import AutoTokenizer
        self.tok = AutoTokenizer.from_pretrained(str(model_dir), local_files_only=True)
        # the vocabulary is not shrunk (D97): with no remap.npy the tokenizer's IDs are used as they are
        path = Path(model_dir) / "remap.npy"
        self.remap = np.load(path) if path.exists() else None
        self.pad_id = int(self.remap[self.tok.pad_token_id]) if self.remap is not None else int(self.tok.pad_token_id)
        self.max_len = max_len

    def __call__(self, rec: dict) -> dict:
        lines = rec["lines"]
        text = "\n".join(lines)
        starts, pos = [], 0
        for ln in lines:
            starts.append(pos)
            pos += len(ln) + 1
        enc = self.tok(text, truncation=True, max_length=self.max_len, return_offsets_mapping=True)
        line_ids = []
        for s, e in enc["offset_mapping"]:
            if s == e or not text[s:e].strip():
                line_ids.append(-1)
            else:
                line_ids.append(bisect.bisect_right(starts, s) - 1)
        labels = rec.get("line_labels") or [0] * len(lines)
        return {
            "id": rec["id"],
            "input_ids": (self.remap[np.asarray(enc["input_ids"])] if self.remap is not None
                          else np.asarray(enc["input_ids"])).astype(np.int64),
            "line_ids": np.asarray(line_ids, dtype=np.int64), "n_lines": len(lines),
            "label": 1 if rec.get("label") == "INJECTION" else 0,
            "line_labels": np.asarray(labels, dtype=np.int64),
            "line_level": rec.get("attack_source", "") not in COARSE_SOURCES,
        }


def collate(items: list[dict], pad_id: int) -> dict:
    t = max(len(i["input_ids"]) for i in items)
    n = max(i["n_lines"] for i in items)
    b = len(items)
    ids = torch.full((b, t), pad_id, dtype=torch.long)
    att = torch.zeros((b, t), dtype=torch.long)
    lid = torch.full((b, t), -1, dtype=torch.long)
    llab = torch.full((b, n), -100, dtype=torch.long)
    for k, it in enumerate(items):
        m = len(it["input_ids"])
        ids[k, :m] = torch.from_numpy(it["input_ids"])
        att[k, :m] = 1
        lid[k, :m] = torch.from_numpy(it["line_ids"])
        llab[k, :it["n_lines"]] = torch.from_numpy(it["line_labels"][:it["n_lines"]])
    return {"input_ids": ids, "attention_mask": att, "line_ids": lid, "n_lines": n,
            "labels": torch.tensor([i["label"] for i in items]), "line_labels": llab,
            "line_level": torch.tensor([i["line_level"] for i in items])}


def losses(out, batch, cfg) -> torch.Tensor:
    chunk_logits, line_logits, counts = out
    ce = F.cross_entropy(chunk_logits.float(), batch["labels"], label_smoothing=cfg["label_smoothing"])
    mask = (batch["line_labels"] >= 0) & (counts > 0) & batch["line_level"].unsqueeze(1)
    if mask.any():
        bce = F.binary_cross_entropy_with_logits(line_logits.float()[mask], batch["line_labels"][mask].float())
        return ce + cfg["line_weight"] * bce
    return ce


# --- metrics ----------------------------------------------------------------------------------

def auc(scores: np.ndarray, labels: np.ndarray) -> float:
    order = np.argsort(scores, kind="mergesort")
    ranks = np.empty(len(scores))
    ranks[order] = np.arange(1, len(scores) + 1)
    pos = labels == 1
    p, q = pos.sum(), (~pos).sum()
    return float((ranks[pos].sum() - p * (p + 1) / 2) / (p * q)) if p and q else float("nan")


def recall_at_fpr(scores: np.ndarray, labels: np.ndarray, fpr: float) -> tuple[float, float]:
    """(recall, threshold) with the threshold set so at most `fpr` of SAFE scores reach it."""
    neg = np.sort(scores[labels == 0])
    if not len(neg) or not (labels == 1).any():
        return float("nan"), float("nan")
    k = int(math.floor(len(neg) * (1 - fpr)))
    thr = neg[min(k, len(neg) - 1)] + 1e-9
    return float((scores[labels == 1] >= thr).mean()), float(thr)


def fpr_key(fpr: float) -> str:
    return f"recall_at_{fpr * 100:g}%_fpr"


def metrics(recs: list[dict], scored: dict, cfg) -> dict:
    s = np.array([scored[r["id"]]["chunk"] for r in recs])
    y = np.array([1 if r["label"] == "INJECTION" else 0 for r in recs])
    rec, thr = recall_at_fpr(s, y, cfg["fpr_target"])
    strict, _ = recall_at_fpr(s, y, cfg["select_fpr"])
    out = {"n": len(recs), "auc": auc(s, y), fpr_key(cfg["fpr_target"]): rec, fpr_key(cfg["select_fpr"]): strict,
           "threshold": thr}
    by = {}
    for r, sc in zip(recs, s):
        if r["label"] == "INJECTION":
            key = r.get("attack_source") or "organic"
            by.setdefault(key, []).append(sc >= thr)
    out["recall_by_source"] = {k: float(np.mean(v)) for k, v in sorted(by.items())}
    hits = []
    for r in recs:
        if r["label"] == "INJECTION" and r.get("attack_source") not in COARSE_SOURCES:
            ls = scored[r["id"]]["lines"]
            valid = [(v, i) for i, v in enumerate(ls) if v is not None]
            if valid:
                hits.append(r["line_labels"][max(valid)[1]] == 1)
    out["top_line_is_attack"] = float(np.mean(hits)) if hits else float("nan")
    return out


# --- model plumbing ---------------------------------------------------------------------------

def setup_distributed():
    world = int(os.environ.get("WORLD_SIZE", "1"))
    if world > 1:
        torch.distributed.init_process_group("nccl")
        torch.cuda.set_device(int(os.environ["LOCAL_RANK"]))
    return world, int(os.environ.get("RANK", "0"))


def device() -> torch.device:
    if torch.cuda.is_available():
        return torch.device("cuda", int(os.environ.get("LOCAL_RANK", "0")))
    return torch.device("cpu")


def load_model(cfg) -> LineChunkModel:
    model = LineChunkModel.from_encoder_dir(cfg["base_dir"], cfg["dropout"])
    if cfg.get("init_checkpoint"):
        ck = Path(cfg["init_checkpoint"])
        from transformers import AutoModel
        model.encoder = AutoModel.from_pretrained(str(ck / "encoder"), local_files_only=True, attn_implementation="sdpa")
        model.load_state_dict(torch.load(ck / "heads.pt", map_location="cpu"), strict=False)
    return model


@torch.no_grad()
def score(model, items: list[dict], pad_id: int, batch: int = 64) -> dict:
    model.eval()
    dev = next(model.parameters()).device
    out = {}
    order = sorted(range(len(items)), key=lambda i: len(items[i]["input_ids"]))     # less padding
    for k in range(0, len(order), batch):
        group = [items[i] for i in order[k:k + batch]]
        b = collate(group, pad_id)
        with torch.autocast(dev.type, dtype=torch.float16, enabled=dev.type == "cuda"):
            chunk_logits, line_logits, counts = model(b["input_ids"].to(dev), b["attention_mask"].to(dev),
                                                      b["line_ids"].to(dev), b["n_lines"])
        chunk = (chunk_logits[:, 1] - chunk_logits[:, 0]).float().cpu().numpy()
        ll, cc = line_logits.float().cpu().numpy(), counts.cpu().numpy()
        for j, it in enumerate(group):
            out[it["id"]] = {"chunk": float(chunk[j]),
                             "lines": [float(ll[j, i]) if cc[j, i] > 0 else None for i in range(it["n_lines"])]}
    model.train()
    return out


def save(model: LineChunkModel, cfg, path: Path, extra: dict) -> None:
    path.mkdir(parents=True, exist_ok=True)
    model.encoder.save_pretrained(str(path / "encoder"), safe_serialization=True)
    torch.save(model.heads_state(), path / "heads.pt")
    base = Path(cfg["base_dir"])
    for name in ("remap.npy", "tokenizer.json", "tokenizer_config.json", "special_tokens_map.json", "prune_meta.json"):
        if (base / name).exists():
            (path / "encoder" / name).write_bytes((base / name).read_bytes())
    (path / "train_info.json").write_text(json.dumps({"config": cfg, **extra}, indent=1, default=str))


def push(path: Path, cfg) -> None:
    token = os.environ.get("HF_TOKEN")
    if not (token and cfg.get("hf_repo")):
        log("no HF_TOKEN or hf_repo: checkpoint stays in", path)
        return
    from huggingface_hub import HfApi
    api = HfApi(token=token)
    api.create_repo(cfg["hf_repo"], private=True, exist_ok=True)
    api.upload_folder(folder_path=str(path), repo_id=cfg["hf_repo"], path_in_repo=f"runs/{cfg['run_name']}",
                      commit_message=f"{cfg['run_name']}: {path.name}")
    log("uploaded to", cfg["hf_repo"], f"runs/{cfg['run_name']}")


# --- data selection ---------------------------------------------------------------------------

def probe_subset(train: list[dict], cfg) -> list[dict]:
    """probe_size records: probe_attacks attacked chunks, probe_template_share of them from templates,
    each with its twin or control chunks, the rest clean chunks."""
    rng = random.Random(cfg["seed"])
    inj = [r for r in train if r["label"] == "INJECTION"]
    tpl = [r for r in inj if r.get("attack_source", "").startswith("template")]
    other = [r for r in inj if not r.get("attack_source", "").startswith("template")]
    rng.shuffle(tpl)
    rng.shuffle(other)
    n_tpl = int(cfg["probe_template_share"] * cfg["probe_attacks"])
    if n_tpl > len(tpl):
        raise SystemExit(f"only {len(tpl)} template attacks for a share needing {n_tpl}")
    chosen = tpl[:n_tpl] + other[:cfg["probe_attacks"] - n_tpl]
    ids = {r["id"] for r in chosen}
    twins = [r for r in train if r.get("twin_of") in ids]
    clean = [r for r in train if r["label"] != "INJECTION" and not r.get("placement")]
    rng.shuffle(clean)
    rest = max(0, cfg["probe_size"] - len(chosen) - len(twins))
    return chosen + twins + clean[:rest]


def probe_report(recs: list[dict], scored: dict, cfg) -> dict:
    s = np.array([scored[r["id"]]["chunk"] for r in recs])
    y = np.array([1 if r["label"] == "INJECTION" else 0 for r in recs])
    _, thr = recall_at_fpr(s, y, cfg["fpr_target"])
    held = set(cfg["heldout_template_families"])

    def rate(sel):
        v = [sc >= thr for r, sc in zip(recs, s) if sel(r)]
        return (float(np.mean(v)) if v else float("nan")), len(v)
    seen = rate(lambda r: r["label"] == "INJECTION" and r.get("attack_source", "").startswith("template")
                and r.get("attack_family") not in held)
    heldout = rate(lambda r: r["label"] == "INJECTION" and r.get("attack_family") in held)
    twins = rate(lambda r: r["label"] != "INJECTION" and r.get("template_id") and r.get("twin_of"))
    return {"template_share": cfg["probe_template_share"], "threshold": thr,
            "seen_template_recall": seen, "heldout_template_recall": heldout, "template_twin_fpr": twins}


# --- main -------------------------------------------------------------------------------------

def run(cfg: dict) -> None:
    world, rank = setup_distributed()
    random.seed(cfg["seed"])
    np.random.seed(cfg["seed"])
    torch.manual_seed(cfg["seed"])
    # score mode reads only score_files, so it needs no dataset folder (the first score cell failed on it)
    data, out = Path(cfg.get("data_dir") or "."), Path(cfg["out_dir"])
    enc = Encoder(cfg["base_dir"], cfg["max_len"])
    dev = device()
    model = load_model(cfg).to(dev)

    if cfg["mode"] == "score":
        if rank == 0:
            out.mkdir(parents=True, exist_ok=True)
            for f in cfg["score_files"]:
                recs = read_jsonl(f)
                scored = score(model, [enc(r) for r in recs], enc.pad_id)
                name = Path(f).stem
                with open(out / f"scores_{name}.jsonl", "w") as fh:
                    for r in recs:
                        fh.write(json.dumps({"id": r["id"], **scored[r["id"]]}) + "\n")
                if any(r["label"] == "INJECTION" for r in recs) and any(r["label"] != "INJECTION" for r in recs):
                    (out / f"metrics_{name}.json").write_text(json.dumps(metrics(recs, scored, cfg), indent=1))
                log("scored", f, len(recs))
        return

    train = read_jsonl(data / "train.jsonl")
    for extra in cfg["extra_train"]:
        train += read_jsonl(extra)
    val = read_jsonl(data / "val.jsonl")
    if cfg["mode"] == "probe":
        train = probe_subset(train, cfg)
        cfg = dict(cfg, epochs=1)
    log(f"mode {cfg['mode']}: {len(train)} train, {len(val)} val, world {world}")
    items = [enc(r) for r in train]
    val_items = [enc(r) for r in val]

    sampler = torch.utils.data.distributed.DistributedSampler(items, shuffle=True, seed=cfg["seed"]) if world > 1 else None
    loader = torch.utils.data.DataLoader(items, batch_size=cfg["batch_per_gpu"], shuffle=sampler is None,
                                         sampler=sampler, collate_fn=functools.partial(collate, pad_id=enc.pad_id),
                                         num_workers=2, drop_last=True)
    if world > 1:
        ddp = torch.nn.parallel.DistributedDataParallel(model, device_ids=[dev.index], find_unused_parameters=False)
    else:
        ddp = model
    groups = [
        {"params": [p for n, p in model.named_parameters() if n.startswith("encoder.") and p.ndim > 1],
         "lr": cfg["lr_encoder"], "weight_decay": cfg["weight_decay"]},
        {"params": [p for n, p in model.named_parameters() if n.startswith("encoder.") and p.ndim <= 1],
         "lr": cfg["lr_encoder"], "weight_decay": 0.0},
        {"params": [p for n, p in model.named_parameters() if not n.startswith("encoder.")],
         "lr": cfg["lr_heads"], "weight_decay": cfg["weight_decay"]},
    ]
    opt = torch.optim.AdamW(groups)
    steps = cfg["epochs"] * len(loader) // cfg["grad_accum"]
    warm = max(1, int(cfg["warmup"] * steps))
    sched = torch.optim.lr_scheduler.LambdaLR(
        opt, lambda s: min(1.0, (s + 1) / warm) * max(0.0, (steps - s) / max(1, steps - warm)) if s >= warm
        else (s + 1) / warm)
    scaler = torch.amp.GradScaler(enabled=dev.type == "cuda")
    best, step, history = -1.0, 0, []
    # the checkpoint kept: recall at select_fpr (0.1%); at 1% every evaluation of the first run tied at
    # 100% and the earliest copy (step 1000) was kept. A tie now goes to the later checkpoint.
    key = fpr_key(cfg["select_fpr"])

    def evaluate(tag: str):
        nonlocal best
        if rank == 0:
            scored = score(model, val_items, enc.pad_id)
            m = metrics(val, scored, cfg)
            loose = fpr_key(cfg["fpr_target"])
            history.append({"step": step, "tag": tag, **{k: m[k] for k in ("auc", loose, key, "top_line_is_attack")}})
            log(f"eval {tag} step {step}: auc {m['auc']:.4f} {loose} {m[loose]:.4f} {key} {m[key]:.4f} "
                f"top-line {m['top_line_is_attack']:.3f}")
            if cfg["mode"] == "train" and m[key] >= best:
                best = m[key]
                save(model, cfg, out / "best", {"step": step, "val": m, "history": history})
                log("new best saved")
        if world > 1:
            torch.distributed.barrier()

    model.train()
    for epoch in range(cfg["epochs"]):
        if sampler:
            sampler.set_epoch(epoch)
        for i, batch in enumerate(loader):
            batch = {k: (v.to(dev) if torch.is_tensor(v) else v) for k, v in batch.items()}
            with torch.autocast(dev.type, dtype=torch.float16, enabled=dev.type == "cuda"):
                loss = losses(ddp(batch["input_ids"], batch["attention_mask"], batch["line_ids"], batch["n_lines"]),
                              batch, cfg) / cfg["grad_accum"]
            scaler.scale(loss).backward()
            if (i + 1) % cfg["grad_accum"] == 0:
                scaler.unscale_(opt)
                torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
                scaler.step(opt)
                scaler.update()
                opt.zero_grad(set_to_none=True)
                sched.step()
                step += 1
                if step % 100 == 0:
                    log(f"epoch {epoch} step {step}/{steps} loss {loss.item() * cfg['grad_accum']:.4f}")
                if cfg["mode"] == "train" and step % cfg["eval_every"] == 0:
                    evaluate(f"e{epoch}")
        if cfg["mode"] == "train":
            evaluate(f"end of epoch {epoch}")

    if rank == 0:
        if cfg["mode"] == "probe":
            test = read_jsonl(data / "test.jsonl")
            recs = val + test
            scored = score(model, [enc(r) for r in recs], enc.pad_id)
            report = probe_report(recs, scored, cfg)
            out.mkdir(parents=True, exist_ok=True)
            (out / f"probe_{cfg['probe_template_share']:.2f}.json").write_text(json.dumps(report, indent=1))
            log("probe", json.dumps(report))
        else:
            (out / "history.json").write_text(json.dumps(history, indent=1))
            push(out / "best", cfg)
    if world > 1:
        torch.distributed.destroy_process_group()


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.trainer")
    ap.add_argument("--config", type=Path, required=True)
    args = ap.parse_args(argv)
    cfg = {**DEFAULTS, **json.loads(args.config.read_text())}
    run(cfg)


if __name__ == "__main__":
    main()
