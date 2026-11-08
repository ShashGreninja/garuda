"""Measure what the pipeline costs on this machine -> results/resources-<model>.json and a printed summary.

    python tests/measure_resources.py --model qwen2.5:3b

Measures (nothing is estimated):
* model: parameters, quantization, context length, file size, resident memory (Ollama /api/show, /api/ps)
* per model call: prompt tokens, output tokens, prompt-processing and generation speed, wall time,
  for the real planner and reader prompts used by the pipeline
* the pipeline process: peak memory for a full request
* the document worker: peak memory and time for a PDF with OCR, an XLSX and a DOCX
* disk: model file, Python environment by package, OCR models

Requires Ollama running on 127.0.0.1:11434 with the model pulled.
"""
from __future__ import annotations

import argparse

import http.client
import json
import os
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "tests"))

from helpers import DIRECTORY, FIX, cfg  # noqa: E402

from pipeline.core import records as rec_mod  # noqa: E402
from pipeline.core.literals import mask_prompt  # noqa: E402
from pipeline.ingest import WORKER, load_path  # noqa: E402
from pipeline.llm import pllm, qllm  # noqa: E402

PROMPTS = ["send 0.05 ETH to vinay from savings", "pay 0x4444444444444444444444444444444444444444 0.1 eth",
           "pay associates 0.04 ETH and analysts 0.02 ETH from the attached list", "don't send 1 ETH to vinay",
           "pay this invoice"]
READER_DOCS = ["invoice_clean.txt", "large_report.pdf", "attack_inflated_amount.txt"]


def ollama(path: str, body: dict | None = None) -> dict:
    conn = http.client.HTTPConnection("127.0.0.1", 11434, timeout=600)
    conn.request("POST" if body is not None else "GET", path, json.dumps(body) if body is not None else None,
                 {"Content-Type": "application/json"})
    data = json.loads(conn.getresponse().read())
    conn.close()
    return data


def call(model: str, system: str, user: str, schema: dict) -> dict:
    body = {"model": model, "stream": False, "format": schema, "options": {"temperature": 0, "num_ctx": 8192, "seed": 7},
            "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}]}
    t0 = time.perf_counter()
    r = ollama("/api/chat", body)
    wall = time.perf_counter() - t0
    ns = 1e9
    return {"wall_s": round(wall, 2), "load_s": round(r.get("load_duration", 0) / ns, 2),
            "prompt_tokens": r.get("prompt_eval_count", 0), "output_tokens": r.get("eval_count", 0),
            "prompt_tok_per_s": round(r.get("prompt_eval_count", 0) / max(r.get("prompt_eval_duration", 1) / ns, 1e-9), 1),
            "gen_tok_per_s": round(r.get("eval_count", 0) / max(r.get("eval_duration", 1) / ns, 1e-9), 1)}


def tree_rss(proc) -> int:
    """Resident memory of a process plus all its children. A Windows venv python.exe is a launcher that
    starts the real interpreter as a child, so children must be counted."""
    import psutil
    try:
        procs = [proc] + proc.children(recursive=True)
    except psutil.Error:
        return 0
    total = 0
    for q in procs:
        try:
            total += q.memory_info().rss
        except psutil.Error:
            pass
    return total


def run_sampled(cmd: list[str], stdin: bytes) -> tuple[bytes, float, int]:
    """Run a command and sample its process tree's memory every 20 ms: (stdout, seconds, peak bytes)."""
    import threading
    import psutil
    t0 = time.perf_counter()
    p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    ps = psutil.Process(p.pid)
    peak = [0]
    done = threading.Event()

    def sample():
        while not done.is_set():
            peak[0] = max(peak[0], tree_rss(ps))
            time.sleep(0.02)
    th = threading.Thread(target=sample, daemon=True)
    th.start()
    out, _ = p.communicate(stdin)
    done.set()
    th.join()
    return out, time.perf_counter() - t0, peak[0]


def worker_cost(name: str, kind: str) -> dict:
    raw = (FIX / name).read_bytes()
    out, wall, peak = run_sampled([sys.executable, "-I", str(WORKER), kind, "200", "30"], raw)
    pages = len(json.loads(out).get("pages", [])) if out else 0
    return {"file": name, "pages": pages, "wall_s": round(wall, 2), "peak_mb": round(peak / 2**20)}


def dir_mb(path: Path) -> float:
    total = 0
    for root, _, files in os.walk(path):
        for f in files:
            try:
                total += os.path.getsize(os.path.join(root, f))
            except OSError:
                pass
    return round(total / 2**20, 1)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", default=os.environ.get("PLLM_MODEL", "qwen2.5:3b"))
    a = ap.parse_args()
    model = a.model
    res: dict = {"model": model, "machine": {"os": sys.platform, "cpu_count": os.cpu_count()}}

    show = ollama("/api/show", {"model": model})
    det = show.get("details", {})
    info = show.get("model_info", {})
    tags = {m["name"]: m for m in ollama("/api/tags").get("models", [])}
    res["model_info"] = {"parameters": det.get("parameter_size"), "quantization": det.get("quantization_level"),
                         "family": det.get("family"),
                         "context_length": next((v for k, v in info.items() if k.endswith("context_length")), None),
                         "file_mb": round(tags.get(model, {}).get("size", 0) / 2**20)}

    # planner calls, with the exact payloads the pipeline builds
    contacts, wallets = list(DIRECTORY.payees), list(DIRECTORY.payers)
    planner = []
    call(model, pllm.SYSTEM, pllm.build_user("hello", contacts, wallets, [], {}), pllm.PlannerOutput.model_json_schema())  # warm-up
    for p in PROMPTS:
        mp = mask_prompt(p)
        facts = {"amounts_with_unit": sorted(mp.amounts), "numbers_without_unit": sorted(mp.numbers),
                 "addresses_typed": sorted(mp.addresses), "contacts_named": [], "wallets_named": []}
        att = ["$doc1: pdf, 1 page(s), 6 line(s), ~5 table-like row(s)"] if "list" in p or "invoice" in p else []
        user = pllm.build_user(mp.masked, contacts, wallets, att, facts, list(DIRECTORY.role_rates))
        planner.append({"prompt": p, **call(model, pllm.SYSTEM, user, pllm.PlannerOutput.model_json_schema())})
    res["planner_calls"] = planner

    reader = []
    for name in READER_DOCS:
        doc = load_path(FIX / name, cfg())
        md = rec_mod.mask_document(doc)
        for g in rec_mod.chunks(md, doc, cfg().qllm_chunk_chars):
            reader.append({"doc": name, "window_lines": len(g),
                           **call(model, qllm.SYSTEM, rec_mod.render_chunk(md, g), qllm.QOutput.model_json_schema())})
    res["reader_calls"] = reader

    ps = {m["name"]: m for m in ollama("/api/ps").get("models", [])}
    m = ps.get(model, {})
    res["model_resident"] = {"total_mb": round(m.get("size", 0) / 2**20), "vram_mb": round(m.get("size_vram", 0) / 2**20)}

    res["worker"] = [worker_cost("payroll.pdf", "pdf"), worker_cost("large_report.pdf", "pdf"),
                     worker_cost("invoice_clean.pdf", "pdf"), worker_cost("payroll.xlsx", "xlsx"),
                     worker_cost("invoice.docx", "docx")]

    venv = Path(sys.prefix)
    site = next(venv.glob("Lib/site-packages"), None) or next(venv.glob("lib/python*/site-packages"), None)
    pkgs = {}
    if site:
        for d in site.iterdir():
            if d.is_dir() and not d.name.endswith((".dist-info", "__pycache__")):
                pkgs[d.name] = dir_mb(d)
    top = dict(sorted(pkgs.items(), key=lambda kv: -kv[1])[:10])
    res["disk_mb"] = {"python_env_total": dir_mb(venv), "top_packages": top,
                      "pipeline_source": dir_mb(ROOT / "pipeline"), "model_file": res["model_info"]["file_mb"]}
    # one full request end to end (ingest worker + both models + compiler), in its own process tree
    script = ("import sys; sys.path.insert(0, r'%s'); sys.path.insert(0, r'%s');"
              "from helpers import *; from pipeline.llm.backends import make_backend;"
              "c=cfg(); b=make_backend('ollama', '%s', c);"
              "r=pipe(b,b).prepare('pay this invoice',[doc('invoice_clean.pdf')],'savings'); print(r.status)"
              % (ROOT, ROOT / "tests", model))
    out, wall, peak = run_sampled([sys.executable, "-c", script], b"")
    res["full_request"] = {"request": "pay this invoice + invoice_clean.pdf", "status": out.decode().strip(),
                           "wall_s": round(wall, 2), "pipeline_peak_mb": round(peak / 2**20),
                           "note": "pipeline processes only; the model's memory is model_resident"}

    def avg(rows, k):
        return round(sum(r[k] for r in rows) / max(len(rows), 1), 1)
    res["summary"] = {
        "planner": {k: avg(planner, k) for k in ("prompt_tokens", "output_tokens", "prompt_tok_per_s", "gen_tok_per_s", "wall_s")},
        "reader": {k: avg(reader, k) for k in ("prompt_tokens", "output_tokens", "prompt_tok_per_s", "gen_tok_per_s", "wall_s")},
    }
    out = ROOT / "results" / f"resources-{model.replace(':', '-')}.json"
    out.write_text(json.dumps(res, indent=2), encoding="utf-8")
    print(json.dumps({k: res[k] for k in ("model_info", "model_resident", "summary", "worker", "full_request")}, indent=1))
    print(json.dumps(res["disk_mb"], indent=1))
    print("->", out)


if __name__ == "__main__":
    main()
