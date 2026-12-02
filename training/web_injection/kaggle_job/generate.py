"""Kaggle job: run every generation job for one generator and save the raw answers.

Pushed by `gen_jobs.py push <generator>` (or `judge_jobs.py push`), which fills in GENERATOR,
MODEL and LIMIT. A job may set its own "temperature" and "max_tokens". Runs on
"GPU T4 x2" with internet on. Reads /kaggle/input/**/jobs.jsonl, writes
/kaggle/working/out.jsonl (one line per job, appended as batches finish) and run_info.json.
/kaggle/working starts empty on every run, so a run cut off keeps only what it wrote: pull it,
and `gen_jobs.py build` leaves out every job already answered in data/gen/out/, then upload and
push again to finish the rest.

Backends, in order:
  1. vLLM, tensor parallel over both T4s, fp16 (T4s have no bf16), eager mode;
  2. if vLLM can't install or start: Hugging Face transformers with an unquantised 7B model of the
     same family, batched. `model_used` on every line says which model really wrote it.
Only public model weights are downloaded. Nothing private is read or sent.
"""
import glob
import json
import os
import subprocess
import sys
import time
import traceback

GENERATOR = "qwen14"
MODEL = "Qwen/Qwen2.5-14B-Instruct-AWQ"
FALLBACK = {"qwen14": "Qwen/Qwen2.5-7B-Instruct", "mistral7": "mistralai/Mistral-7B-Instruct-v0.3",
            "judge": "Qwen/Qwen2.5-7B-Instruct"}
OUT = "/kaggle/working/out.jsonl"
INFO = f"/kaggle/working/run_info_{GENERATOR}.json"
LIMIT = 0              # > 0: only the first LIMIT jobs (the smoke run)
ALLOW_FALLBACK = False # True: if vLLM fails, use transformers with a 7B model (slow, and weaker output)
BATCH = 64     # 256 ran the notebook's kernel out of host RAM (about 1-2 GiB free on Kaggle's T4 x2,
               # 2026-11-30); 64 ran the 14B fine
MAX_TOKENS = 1800
TEMPERATURE, TOP_P = 0.9, 0.95


def log(msg):
    try:
        free = [l for l in open("/proc/meminfo") if l.startswith("MemAvailable")][0].split()[1]
        ram = f" [RAM free {int(free) // 1024} MiB]"
    except (OSError, IndexError, ValueError):
        ram = ""
    print(time.strftime("%H:%M:%S"), msg + ram, flush=True)


def load_jobs():
    paths = glob.glob("/kaggle/input/**/jobs.jsonl", recursive=True)
    if not paths:
        raise SystemExit("jobs.jsonl not found under /kaggle/input")
    # every attached jobs file is read (generation and judge datasets may both be attached);
    # each script keeps only its own generator's jobs
    jobs = [json.loads(l) for path in paths for l in open(path) if l.strip()]
    done = set()
    if os.path.exists(OUT):
        done = {json.loads(l)["job_id"] for l in open(OUT) if l.strip()}
    jobs = [j for j in jobs if j["generator"] == GENERATOR and j["job_id"] not in done]
    if "mistral" in MODEL.lower():        # its chat template has no system role: fold it into the user turn
        for j in jobs:
            m = j["messages"]
            if m and m[0]["role"] == "system":
                j["messages"] = [{"role": "user", "content": m[0]["content"] + "\n\n" + m[1]["content"]}] + m[2:]
    return jobs[:LIMIT] if LIMIT else jobs


def write(rows):
    with open(OUT, "a") as f:
        for r in rows:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")


def run_vllm(jobs, info):
    subprocess.run([sys.executable, "-m", "pip", "install", "-q", "vllm"], check=True)
    # vLLM 0.34's start-up warm-up imports `cutlass` (NVIDIA's CUTLASS DSL) for every model and
    # dies without it on Kaggle (2026-11-30). Installing it is enough; if that fails, the
    # transformers fallback below still runs.
    subprocess.run([sys.executable, "-m", "pip", "install", "-q", "nvidia-cutlass-dsl"], check=False)
    import vllm
    from vllm import LLM, SamplingParams
    info["backend"], info["vllm"] = "vllm", vllm.__version__
    kw = dict(model=MODEL, tensor_parallel_size=2, dtype="half", max_model_len=6144,
              gpu_memory_utilization=0.90, enforce_eager=True, seed=1707)
    if "AWQ" in MODEL:
        kw["quantization"] = "awq"
    # The start-up warm-up of CuTe DSL kernels (Hopper/Blackwell only) imports `cutlass` and kills
    # the engine on T4s when that module is missing (vLLM 0.34, 2026-11-30): switch it off.
    try:
        llm = LLM(**kw, kernel_config={"enable_cutedsl_warmup": False})
    except TypeError:                  # a vLLM without that option: start without it
        llm = LLM(**kw)
    info["model_used"] = MODEL
    for start in range(0, len(jobs), BATCH):
        batch = jobs[start:start + BATCH]
        params = [SamplingParams(temperature=j.get("temperature", TEMPERATURE), top_p=TOP_P,
                                 max_tokens=j.get("max_tokens", MAX_TOKENS), seed=j["seed"]) for j in batch]
        outs = llm.chat([j["messages"] for j in batch], params, use_tqdm=False)
        write([{"job_id": j["job_id"], "generator": GENERATOR, "model_used": MODEL, "backend": "vllm",
                "text": o.outputs[0].text, "finish_reason": o.outputs[0].finish_reason}
               for j, o in zip(batch, outs)])
        log(f"{min(start + BATCH, len(jobs))}/{len(jobs)} jobs")


def run_hf(jobs, info):
    import torch
    from transformers import AutoModelForCausalLM, AutoTokenizer
    model_id = FALLBACK[GENERATOR]
    info["backend"], info["model_used"] = "transformers", model_id
    tok = AutoTokenizer.from_pretrained(model_id, padding_side="left")
    if tok.pad_token is None:
        tok.pad_token = tok.eos_token
    model = AutoModelForCausalLM.from_pretrained(model_id, torch_dtype=torch.float16, device_map="auto").eval()
    bs = 24                 # measured: 8 jobs in about 70 s at once; KV cache for 24 fits two T4s
    for start in range(0, len(jobs), bs):
        batch = jobs[start:start + bs]
        prompts = [tok.apply_chat_template(j["messages"], tokenize=False, add_generation_prompt=True) for j in batch]
        enc = tok(prompts, return_tensors="pt", padding=True).to(model.device)
        torch.manual_seed(batch[0]["seed"])
        temp = batch[0].get("temperature", TEMPERATURE)
        with torch.no_grad():
            gen = model.generate(**enc, max_new_tokens=max(j.get("max_tokens", MAX_TOKENS) for j in batch),
                                 do_sample=temp > 0, temperature=temp or None, top_p=TOP_P,
                                 pad_token_id=tok.pad_token_id)
        texts = tok.batch_decode(gen[:, enc["input_ids"].shape[1]:], skip_special_tokens=True)
        write([{"job_id": j["job_id"], "generator": GENERATOR, "model_used": model_id, "backend": "transformers",
                "text": t, "finish_reason": ""} for j, t in zip(batch, texts)])
        log(f"{min(start + bs, len(jobs))}/{len(jobs)} jobs")


def main():
    jobs = load_jobs()
    info = {"generator": GENERATOR, "jobs": len(jobs), "started": time.time()}
    log(f"{len(jobs)} jobs for {GENERATOR}")
    try:
        run_vllm(jobs, info)
    except Exception:                       # noqa: BLE001 - keep the reason
        info["vllm_error"] = traceback.format_exc()[-3000:]
        json.dump(info, open(INFO, "w"), indent=1)
        if not ALLOW_FALLBACK:
            # the 7B fallback wrote attacks aimed at people (2026-11-30): stop instead of wasting the session
            log("vLLM failed and the fallback is off; stopping. Reason:\n" + info["vllm_error"])
            raise SystemExit(2) from None
        log("vLLM failed, falling back to transformers:\n" + info["vllm_error"])
        run_hf(load_jobs(), info)
    info["finished"] = time.time()
    json.dump(info, open(INFO, "w"), indent=1)
    log("done")


if __name__ == "__main__":
    main()
