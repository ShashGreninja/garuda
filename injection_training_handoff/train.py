"""Fine-tune Horizon-Labs/prompt-injection-guard-base on the prepared data.

    python train.py --data data --out models/pig-base-ft
    python train.py --data data_smoke --out models/smoke --max-steps 4      # smoke test

Plain PyTorch loop (no Trainer/accelerate). Works on CUDA (bf16), Apple MPS (fp32) or CPU.
The text is preprocessed exactly like production (common.model_text: invisible chars
removed, 0x addresses -> "[wallet]"). Saves the best epoch by validation ROC-AUC.
"""
import argparse
import hashlib
import json
import math
import random
import shutil
import time
from pathlib import Path

import torch
from huggingface_hub import snapshot_download
from torch.utils.data import DataLoader
from transformers import (AutoModelForSequenceClassification, AutoTokenizer,
                          DataCollatorWithPadding, get_linear_schedule_with_warmup)

from common import BASE_MODEL, BASE_REVISION, model_text, pick_device


def load(path):
    return [json.loads(l) for l in open(path, encoding="utf-8")]


def auc(scores, labels):
    pairs = sorted(zip(scores, labels))
    ranks, i = [0.0] * len(pairs), 0
    while i < len(pairs):
        j = i
        while j < len(pairs) and pairs[j][0] == pairs[i][0]:
            j += 1
        for k in range(i, j):
            ranks[k] = (i + j + 1) / 2
        i = j
    npos = sum(labels)
    nneg = len(labels) - npos
    if not npos or not nneg:
        return float("nan")
    sp = sum(r for r, (_, y) in zip(ranks, pairs) if y)
    return (sp - npos * (npos + 1) / 2) / (npos * nneg)


@torch.no_grad()
def evaluate(model, loader, device):
    model.eval()
    scores, labels, loss_sum, n = [], [], 0.0, 0
    for b in loader:
        b = {k: v.to(device) for k, v in b.items()}
        out = model(**b)
        loss_sum += out.loss.item() * len(b["labels"])
        n += len(b["labels"])
        scores += out.logits.float().softmax(-1)[:, 1].tolist()
        labels += b["labels"].tolist()
    model.train()
    if device == "mps":
        torch.mps.empty_cache()
    res = {"loss": loss_sum / n, "auc": auc(scores, labels)}
    for t in (0.3, 0.5):
        tp = sum(s >= t and y for s, y in zip(scores, labels))
        fp = sum(s >= t and not y for s, y in zip(scores, labels))
        res[f"recall@{t}"] = tp / max(sum(labels), 1)
        res[f"fpr@{t}"] = fp / max(len(labels) - sum(labels), 1)
    return res


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--data", default="data")
    ap.add_argument("--out", default="models/pig-base-ft")
    ap.add_argument("--epochs", type=int, default=2)
    ap.add_argument("--lr", type=float, default=2e-5)
    ap.add_argument("--batch", type=int, default=0, help="0 = auto (16 cuda, 2 mps/cpu)")
    ap.add_argument("--grad-accum", type=int, default=0, help="0 = auto (1 cuda, 8 mps/cpu)")
    ap.add_argument("--grad-checkpointing", choices=["auto", "on", "off"], default="auto",
                    help="trade compute for memory; auto = on for mps/cpu")
    ap.add_argument("--max-len", type=int, default=1024)
    ap.add_argument("--warmup", type=float, default=0.1)
    ap.add_argument("--weight-decay", type=float, default=0.01)
    ap.add_argument("--seed", type=int, default=1707)
    ap.add_argument("--max-steps", type=int, default=0, help="stop early (smoke tests)")
    a = ap.parse_args()

    random.seed(a.seed)
    torch.manual_seed(a.seed)
    device = pick_device()
    batch = a.batch or (16 if device == "cuda" else 2)
    accum = a.grad_accum or (1 if device == "cuda" else 8)
    amp = device == "cuda" and torch.cuda.is_bf16_supported()
    print(f"device={device} batch={batch} grad_accum={accum} (effective {batch * accum}) bf16={amp}")

    tok = AutoTokenizer.from_pretrained(BASE_MODEL, revision=BASE_REVISION)
    model = AutoModelForSequenceClassification.from_pretrained(BASE_MODEL, revision=BASE_REVISION).to(device)
    assert model.config.id2label[1] == "INJECTION", model.config.id2label
    if a.grad_checkpointing == "on" or (a.grad_checkpointing == "auto" and device != "cuda"):
        model.gradient_checkpointing_enable()
        print("gradient checkpointing: on")

    def encode(rows):
        enc = tok([model_text(r["text"]) for r in rows], truncation=True, max_length=a.max_len,
                  return_token_type_ids=False)
        return [{"input_ids": i, "attention_mask": m, "labels": r["label"]}
                for i, m, r in zip(enc["input_ids"], enc["attention_mask"], rows)]

    train_rows, val_rows = load(Path(a.data) / "train.jsonl"), load(Path(a.data) / "val.jsonl")
    train_ds, val_ds = encode(train_rows), encode(val_rows)
    trunc = sum(len(x["input_ids"]) >= a.max_len for x in train_ds)
    print(f"train {len(train_ds)} val {len(val_ds)} | truncated at {a.max_len} tokens: {trunc}")
    coll = DataCollatorWithPadding(tok)
    train_dl = DataLoader(train_ds, batch_size=batch, shuffle=True, collate_fn=coll)
    val_dl = DataLoader(val_ds, batch_size=batch, shuffle=False, collate_fn=coll)

    steps_per_epoch = math.ceil(len(train_dl) / accum)
    total = a.max_steps or steps_per_epoch * a.epochs
    nd = ["bias", "LayerNorm.weight", "norm.weight"]
    params = [{"params": [p for n, p in model.named_parameters() if not any(x in n for x in nd)], "weight_decay": a.weight_decay},
              {"params": [p for n, p in model.named_parameters() if any(x in n for x in nd)], "weight_decay": 0.0}]
    opt = torch.optim.AdamW(params, lr=a.lr)
    sched = get_linear_schedule_with_warmup(opt, int(total * a.warmup), total)

    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    log = open(out / "train_log.jsonl", "w")
    print("baseline (before training) on val:", base := evaluate(model, val_dl, device))
    log.write(json.dumps({"epoch": 0, **base}) + "\n")

    best, step, t0 = -1.0, 0, time.time()
    model.train()
    for epoch in range(1, a.epochs + 1):
        opt.zero_grad()
        for i, b in enumerate(train_dl, 1):
            b = {k: v.to(device) for k, v in b.items()}
            with torch.autocast("cuda", dtype=torch.bfloat16, enabled=amp):
                loss = model(**b).loss / accum
            loss.backward()
            if i % accum == 0 or i == len(train_dl):
                torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
                opt.step()
                sched.step()
                opt.zero_grad()
                step += 1
                if step % 20 == 0:
                    print(f"epoch {epoch} step {step}/{total} loss {loss.item() * accum:.4f} {time.time() - t0:.0f}s", flush=True)
                if a.max_steps and step >= a.max_steps:
                    break
        res = evaluate(model, val_dl, device)
        print(f"epoch {epoch} val: {res}", flush=True)
        log.write(json.dumps({"epoch": epoch, "step": step, **res}) + "\n")
        log.flush()
        if res["auc"] > best:
            best = res["auc"]
            model.save_pretrained(out)
            tok.save_pretrained(out)
            print(f"  saved (best val AUC {best:.4f})")
        if a.max_steps and step >= a.max_steps:
            break

    # provenance + licence files travel with the weights
    snap = Path(snapshot_download(BASE_MODEL, revision=BASE_REVISION, allow_patterns=["LICENSE", "NOTICE"]))
    for f in ("LICENSE", "NOTICE"):
        if (snap / f).exists():
            shutil.copy(snap / f, out / f)
    data_hash = hashlib.sha256(open(Path(a.data) / "train.jsonl", "rb").read()).hexdigest()
    weights = out / "model.safetensors"
    meta = {"base_model": BASE_MODEL, "base_revision": BASE_REVISION, "args": vars(a), "device": device,
            "best_val_auc": best, "train_data_sha256": data_hash,
            "weights_sha256": hashlib.sha256(weights.read_bytes()).hexdigest() if weights.exists() else None,
            "finished": time.strftime("%Y-%m-%d %H:%M:%S"), "seconds": round(time.time() - t0)}
    json.dump(meta, open(out / "training_meta.json", "w"), indent=2)
    print("done:", json.dumps(meta, indent=2))


if __name__ == "__main__":
    main()
