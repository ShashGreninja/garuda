"""Kaggle training: dataset uploads and the notebook cells (interactive sessions, D98; the
background queue stays QUEUED, I62).

    uv run python -m training.web_injection.train_jobs upload        # wi-data-v0 and wi-data-probe (private)
    uv run python -m training.web_injection.train_jobs cells         # data/train/notebook/{probes,train,score,score_mine1,mine1,mine2}.py

Each cell is self-contained:
  - writes our training code (training/web_injection/{model,trainer}.py) into /kaggle/working/code,
  - downloads the base model from Hugging Face at a pinned revision (config, weights, tokenizer only),
  - reads HF_TOKEN from Kaggle Secrets (never from code) for the private model repo,
  - runs the trainer with torchrun on both T4s, tees the log to /kaggle/working, and ends with a
    zip of the results and a download link.
Upload folders hold only what training needs: no audit file and no fresh-set page list.
"""
from __future__ import annotations

import argparse
import json
import os
import shutil
import sys
from pathlib import Path

from .cc import DATA
from .gen_jobs import KAGGLE_USER, kaggle

HERE = Path(__file__).resolve().parent
TRAIN = DATA / "train"
BASE_REPO = "Horizon-Labs/prompt-injection-guard-base"
BASE_REVISION = "24acea467194b6747dff34d8ec421af40e77b16f"
HF_REPO = "lumen-seq-a1"            # private model repository (neutral name, chosen 2026-12-01)
DATASETS = {"wi-data-v0": DATA / "dataset" / "v0", "wi-data-probe": DATA / "dataset" / "v0-probe"}
UPLOAD_FILES = ("train.jsonl", "val.jsonl", "test.jsonl", "eval_pages.jsonl", "mining_pool.jsonl", "manifest.json",
                "quality.json", "assemble_report.json")
CODE_FILES = ("__init__.py", "model.py", "trainer.py")

CELL = r'''# {title}
# Before running: GPU T4 x2, Internet on, Persistence "Files only"; inputs {inputs};
# Add-ons -> Secrets: HF_TOKEN switched on for this notebook. A fresh session is best (no vLLM).
import glob, json, os, subprocess, sys, zipfile
from IPython.display import FileLink, display
CODE = {code}
CONFIGS = {configs}
W = "/kaggle/working"
for rel, text in CODE.items():
    path = os.path.join(W, "code", rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    open(path, "w").write(text)
import transformers
print("transformers", transformers.__version__, flush=True)
from huggingface_hub import snapshot_download
base = snapshot_download("{base_repo}", revision="{base_revision}", local_dir=W + "/base",
                         allow_patterns=["config.json", "model.safetensors", "tokenizer.json",
                                         "tokenizer_config.json", "special_tokens_map.json"])
env = dict(os.environ)
try:
    from kaggle_secrets import UserSecretsClient
    env["HF_TOKEN"] = UserSecretsClient().get_secret("HF_TOKEN")
    print("HF_TOKEN read from Kaggle Secrets", flush=True)
except Exception as exc:
    print("no HF_TOKEN secret (", type(exc).__name__, "): results stay in /kaggle/working", flush=True)

def find(input_name, fname):
    hits = [p for p in glob.glob("/kaggle/input/**/" + fname, recursive=True) if input_name in p]
    if not hits:
        raise SystemExit(f"{{fname}} of {{input_name}} not found under /kaggle/input: attach the dataset")
    return os.path.dirname(hits[0])

for name, cfg in CONFIGS.items():
    cfg = dict(cfg, base_dir=base, out_dir=W + "/out/" + cfg["run_name"])
    if "data_input" in cfg:
        cfg["data_dir"] = find(cfg.pop("data_input"), "train.jsonl")
    if cfg.get("score_inputs"):
        d = find(cfg.pop("score_inputs"), "test.jsonl")
        cfg["score_files"] = [os.path.join(d, f) for f in cfg["score_files"]]
    if cfg.get("extra_inputs"):
        cfg["extra_train"] = [os.path.join(find(name, fname), fname) for name, fname in cfg.pop("extra_inputs")]
    ck = cfg.get("init_checkpoint", "")
    if ck.startswith("best_of:"):
        cfg["init_checkpoint"] = W + "/out/" + ck.split(":", 1)[1] + "/best"
    elif ck.startswith("hf:"):
        sub = ck.split(":", 1)[1]
        local = snapshot_download(cfg["hf_repo"], allow_patterns=[sub + "/*"], token=env.get("HF_TOKEN"),
                                  local_dir=W + "/ckpt")
        cfg["init_checkpoint"] = os.path.join(local, sub)
    cpath = f"{{W}}/{{name}}.json"
    json.dump(cfg, open(cpath, "w"), indent=1)
    print(f"=== {{name}}", flush=True)
    with open(f"{{W}}/log_{{name}}.txt", "a") as logf:
        proc = subprocess.Popen(["torchrun", "--nproc_per_node", "2", "-m", "training.web_injection.trainer",
                                 "--config", cpath], cwd=W + "/code", env=env, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, text=True)
        for line in proc.stdout:
            print(line, end="", flush=True)
            logf.write(line)
            logf.flush()
        print(f"=== {{name}} finished with exit code {{proc.wait()}}", flush=True)

with zipfile.ZipFile(W + "/results.zip", "w", zipfile.ZIP_DEFLATED) as z:
    for f in glob.glob(W + "/log_*.txt") + glob.glob(W + "/*.json"):
        z.write(f, os.path.basename(f))
    for f in glob.glob(W + "/out/**/*.json*", recursive=True):
        z.write(f, os.path.relpath(f, W))
os.chdir(W)
print("Download this now (the files vanish when the session stops):")
display(FileLink("results.zip"))
'''

COMMON = {"hf_repo": "", "seed": 1707}


def code_sources() -> dict[str, str]:
    files = {"training/__init__.py": ""}
    for name in CODE_FILES:
        files[f"training/web_injection/{name}"] = (HERE / name).read_text()
    return files


def configs(kind: str, hf_user: str) -> dict:
    repo = f"{hf_user}/{HF_REPO}" if hf_user else ""
    if kind == "probes":
        return {f"probe_{int(s * 100):02d}": {**COMMON, "mode": "probe", "data_input": "wi-data-probe",
                                               "probe_template_share": s, "run_name": f"probe_{int(s * 100):02d}"}
                for s in (0.05, 0.10, 0.15)}
    if kind == "train":
        # training, then scoring the best checkpoint in the same session (it is on local disk there)
        return {"train": {**COMMON, "mode": "train", "data_input": "wi-data-v0", "run_name": "train",
                          "hf_repo": repo},
                "score": {**COMMON, "mode": "score", "run_name": "score", "init_checkpoint": "best_of:train",
                          "score_inputs": "wi-data-v0",
                          "score_files": ["val.jsonl", "test.jsonl", "eval_pages.jsonl", "mining_pool.jsonl"]}}
    if kind == "score":
        # scores of a checkpoint already on the HF repo (the first train cell's own scoring step failed)
        return {"score": {**COMMON, "mode": "score", "run_name": "score_train", "hf_repo": repo,
                          "init_checkpoint": "hf:runs/train", "score_inputs": "wi-data-v0",
                          "score_files": ["val.jsonl", "test.jsonl", "eval_pages.jsonl", "mining_pool.jsonl"]}}
    if kind.startswith("score_mine"):
        # a mining run's results.zip was lost; its model is on the HF repo. No mining pool: no next round.
        run = kind[len("score_"):]
        return {"score": {**COMMON, "mode": "score", "run_name": kind, "hf_repo": repo,
                          "init_checkpoint": f"hf:runs/{run}", "score_inputs": "wi-data-v0",
                          "score_files": ["val.jsonl", "test.jsonl", "eval_pages.jsonl"]}}
    if kind.startswith("mine"):
        n = int(kind[4:])
        prev = "runs/train" if n == 1 else f"runs/mine{n - 1}"
        run = f"mine{n}"
        # one more epoch from the previous best, with the mined hard negatives, at a lower learning rate
        return {run: {**COMMON, "mode": "train", "data_input": "wi-data-v0", "run_name": run, "hf_repo": repo,
                      "init_checkpoint": "hf:" + prev, "extra_inputs": [[f"wi-mine-r{n}", "extra_train.jsonl"]],
                      "epochs": 1, "lr_encoder": 1e-5, "lr_heads": 3e-5, "warmup": 0.03},
                "score": {**COMMON, "mode": "score", "run_name": "score", "init_checkpoint": f"best_of:{run}",
                          "score_inputs": "wi-data-v0",
                          "score_files": ["val.jsonl", "test.jsonl", "eval_pages.jsonl", "mining_pool.jsonl"]}}
    raise ValueError(kind)


def write_cells(hf_user: str) -> dict[str, Path]:
    out = {}
    titles = {"probes": "Template ceiling probes: templates at 5%, 10% and 15% of attacks, 1 epoch each",
              "train": "Main training (up to 3 epochs, best checkpoint on val, pushed to the private HF repo), "
                       "then raw scores for val, test, eval_pages and the mining pool"}
    titles.update({f"mine{n}": f"Mining round {n}: one more epoch from the previous best with the mined hard "
                               f"negatives, pushed to the private HF repo, then raw scores" for n in (1, 2)})
    titles["score"] = "Raw scores of the step-1000 checkpoint (runs/train on the private HF repo)"
    titles["score_mine1"] = "Raw scores of the mining-round-1 model (runs/mine1 on the private HF repo)"
    inputs = {"probes": "wi-data-probe", "train": "wi-data-v0", "score": "wi-data-v0", "score_mine1": "wi-data-v0",
              "mine1": "wi-data-v0 and wi-mine-r1",
              "mine2": "wi-data-v0 and wi-mine-r2"}
    for kind in ("probes", "train", "score", "score_mine1", "mine1", "mine2"):
        cell = CELL.format(title=titles[kind], inputs=inputs[kind], code=repr(code_sources()),
                           configs=repr(configs(kind, hf_user)), base_repo=BASE_REPO, base_revision=BASE_REVISION)
        path = TRAIN / "notebook" / f"{kind}.py"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(cell)
        out[kind] = path
    return out


def upload() -> None:
    for slug, src in DATASETS.items():
        stage = TRAIN / "upload" / slug
        if stage.exists():
            shutil.rmtree(stage)
        stage.mkdir(parents=True)
        for name in UPLOAD_FILES:
            if (src / name).exists():
                os.link(src / name, stage / name)
        (stage / "dataset-metadata.json").write_text(json.dumps(
            {"title": slug, "id": f"{KAGGLE_USER}/{slug}", "licenses": [{"name": "other"}]}, indent=2))
        exists = kaggle("datasets", "status", f"{KAGGLE_USER}/{slug}") == 0
        rc = (kaggle("datasets", "version", "-p", str(stage), "-m", "rebuilt") if exists
              else kaggle("datasets", "create", "-p", str(stage)))
        if rc:
            raise SystemExit(f"upload of {slug} failed")


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.train_jobs")
    ap.add_argument("cmd", choices=["upload", "cells"])
    ap.add_argument("--hf-user", default=os.environ.get("HF_USER", ""), help="Hugging Face user owning lumen-seq-a1")
    args = ap.parse_args(argv)
    if args.cmd == "upload":
        upload()
    else:
        print(json.dumps({k: str(v) for k, v in write_cells(args.hf_user).items()}, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
