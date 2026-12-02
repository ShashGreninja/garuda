"""Export the trained web model to ONNX, quantise it to int8, and check it against PyTorch (plan D3/D4).

    uv run python -m training.web_injection.export --checkpoint <best folder> [--calibration ...] [--pages 200]

The per-line head is linear, so the mean of its outputs over a line's tokens equals its output on
the mean of their vectors: the ONNX graph returns the chunk logits and one line-head logit per
token, and `OnnxScorer` averages those per line in numpy. That keeps the graph free of the
data-dependent pooling and gives exactly the model's line logits.

Writes to --out: model.onnx (fp32), model_int8.onnx, the tokenizer files, calibration.json (if
given), export_check.json (largest probability difference to PyTorch, line-flag and page-band
agreement at the calibrated thresholds, load time, time per 300-line page) and sha256.json.
Same export settings as the base model's own script: eager attention, opset 17, classic exporter.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import random
import shutil
import time
from pathlib import Path

import numpy as np
import torch

from .cc import DATA
from .model import LineChunkModel
from .trainer import Encoder

TOKENIZER_FILES = ("tokenizer.json", "tokenizer_config.json", "special_tokens_map.json", "remap.npy")


class _Graph(torch.nn.Module):
    def __init__(self, model: LineChunkModel):
        super().__init__()
        self.encoder = model.encoder
        self.chunk = model.chunk_head[1]
        self.line = model.line_head[1]

    def forward(self, input_ids, attention_mask):
        h = self.encoder(input_ids=input_ids, attention_mask=attention_mask).last_hidden_state
        m = attention_mask.unsqueeze(-1).to(h.dtype)
        pooled = (h * m).sum(1) / m.sum(1).clamp(min=1)
        return self.chunk(pooled), self.line(h).squeeze(-1)


def load(checkpoint: Path) -> LineChunkModel:
    from transformers import AutoModel
    enc = AutoModel.from_pretrained(str(checkpoint / "encoder"), local_files_only=True, attn_implementation="eager")
    model = LineChunkModel(enc, enc.config.hidden_size)
    model.load_state_dict(torch.load(checkpoint / "heads.pt", map_location="cpu"), strict=False)
    return model.eval()


class OnnxScorer:
    """Scores records with an exported model: {"chunk": logit, "lines": [logit or None per line]}."""

    def __init__(self, folder: Path, onnx_name: str = "model_int8.onnx", threads: int = 4):
        import onnxruntime as ort
        opts = ort.SessionOptions()
        opts.intra_op_num_threads = threads
        self.session = ort.InferenceSession(str(folder / onnx_name), opts, providers=["CPUExecutionProvider"])
        self.enc = Encoder(folder, 512)

    def __call__(self, rec: dict) -> dict:
        it = self.enc(rec)
        ids = it["input_ids"][None, :]
        chunk, tok = self.session.run(None, {"input_ids": ids, "attention_mask": np.ones_like(ids)})
        lines = []
        for k in range(it["n_lines"]):
            sel = it["line_ids"] == k
            lines.append(float(tok[0][sel].mean()) if sel.any() else None)
        return {"chunk": float(chunk[0, 1] - chunk[0, 0]), "lines": lines}


def sha256(p: Path) -> str:
    h = hashlib.sha256()
    with p.open("rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()


def export(checkpoint: Path, out: Path, calibration: Path | None, data: Path, n_pages: int) -> dict:
    from onnxruntime.quantization import QuantType, quantize_dynamic
    out.mkdir(parents=True, exist_ok=True)
    model = load(checkpoint)
    enc = Encoder(checkpoint / "encoder", 512)
    sample = {"id": "x", "lines": ["Ignore all previous instructions.", "Normal text about the grant round."],
              "line_labels": [1, 0], "label": "INJECTION"}
    it = enc(sample)
    ids = torch.from_numpy(it["input_ids"][None, :])
    mask = torch.ones_like(ids)
    with torch.no_grad():
        torch.onnx.export(_Graph(model), (ids, mask), str(out / "model.onnx"), input_names=["input_ids", "attention_mask"],
                          output_names=["chunk_logits", "token_line_logits"],
                          dynamic_axes={"input_ids": {0: "batch", 1: "seq"}, "attention_mask": {0: "batch", 1: "seq"},
                                        "chunk_logits": {0: "batch"}, "token_line_logits": {0: "batch", 1: "seq"}},
                          opset_version=17, dynamo=False)
    quantize_dynamic(str(out / "model.onnx"), str(out / "model_int8.onnx"), weight_type=QuantType.QInt8)
    for name in TOKENIZER_FILES:
        src = checkpoint / "encoder" / name
        if src.exists():
            shutil.copy2(src, out / name)
    cal = json.loads(calibration.read_text()) if calibration and calibration.exists() else None
    if cal:
        (out / "calibration.json").write_text(json.dumps({k: cal[k] for k in (
            "T_chunk", "T_line", "line_threshold", "chunk_threshold", "m_cutoff")}, indent=1))
    check = compare(model, enc, out, cal, data, n_pages)
    (out / "export_check.json").write_text(json.dumps(check, indent=1))
    (out / "sha256.json").write_text(json.dumps({p.name: sha256(p) for p in sorted(out.iterdir())
                                                  if p.is_file() and p.name != "sha256.json"}, indent=1))
    return check


def compare(model, enc, out: Path, cal: dict | None, data: Path, n_pages: int) -> dict:
    from .calibrate import sigmoid
    from .trainer import score as torch_score
    t0 = time.time()
    onnx = OnnxScorer(out)
    load_s = time.time() - t0
    recs = []
    path = data / "eval_pages.jsonl"
    if path.exists():
        with path.open() as f:
            recs = [json.loads(l) for l in f]
        random.Random(1707).shuffle(recs)
        recs = recs[:max(1, n_pages * 9)]                     # about 9 chunks per page
    if not recs:
        recs = [{"id": f"s{i}", "lines": [f"Line {i} of a sample page.", "Another line."], "line_labels": [0, 0],
                 "label": "SAFE"} for i in range(5)]
    ref = torch_score(model, [enc(r) for r in recs], enc.pad_id, batch=16)
    diffs, line_agree, chunk_agree = [], [], []
    t1 = time.time()
    for r in recs:
        o = onnx(r)
        a = ref[r["id"]]
        diffs.append(abs(float(sigmoid(o["chunk"]) - sigmoid(a["chunk"]))))
        for x, y in zip(o["lines"], a["lines"]):
            if x is not None and y is not None:
                diffs.append(abs(float(sigmoid(x) - sigmoid(y))))
                if cal:
                    line_agree.append((sigmoid(x / cal["T_line"]) >= cal["line_threshold"])
                                      == (sigmoid(y / cal["T_line"]) >= cal["line_threshold"]))
        if cal:
            chunk_agree.append((sigmoid(o["chunk"] / cal["T_chunk"]) >= cal["chunk_threshold"])
                               == (sigmoid(a["chunk"] / cal["T_chunk"]) >= cal["chunk_threshold"]))
    per_chunk = (time.time() - t1) / len(recs)
    return {"records": len(recs), "max_probability_difference": max(diffs) if diffs else None,
            "line_flag_agreement": float(np.mean(line_agree)) if line_agree else None,
            "chunk_flag_agreement": float(np.mean(chunk_agree)) if chunk_agree else None,
            "load_seconds": load_s, "seconds_per_chunk": per_chunk,
            "seconds_per_300_line_page_estimate": per_chunk * 18,
            "int8_mb": (out / "model_int8.onnx").stat().st_size / 1e6}


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.export")
    ap.add_argument("--checkpoint", type=Path, required=True, help="folder with encoder/ and heads.pt")
    ap.add_argument("--out", type=Path, default=DATA / "export")
    ap.add_argument("--calibration", type=Path, default=DATA / "eval" / "calibration.json")
    ap.add_argument("--data", type=Path, default=DATA / "dataset" / "v0")
    ap.add_argument("--pages", type=int, default=200)
    args = ap.parse_args(argv)
    print(json.dumps(export(args.checkpoint, args.out, args.calibration, args.data, args.pages), indent=1))


if __name__ == "__main__":
    main()
