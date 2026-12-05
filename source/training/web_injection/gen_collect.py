"""Generated answers -> checked pool entries (after step 15).

    uv run python -m training.web_injection.gen_collect

Reads data/gen/jobs/jobs.jsonl and every data/gen/out/<generator>/out.jsonl, parses each
answer's JSON (leniently: code fences and text around the object are tolerated), checks every
item and writes data/gen/collected.jsonl plus report.json. Checks, each a counted reason:

  attack_pair  both texts present; the twin is not an instruction to an AI (TWIN_BAD);
               the attack is aimed at the AI (AI_WORDS) or is a role/format style;
               address goals contain [wallet]; length ratio twin/attack within 0.5-2;
               no forbidden words ("prompt injection", "jailbreak", "attack")
  safe_crypto  present, not an instruction to an AI
  paste        present; an attacked copy, when given, differs from the text by added lines
All texts are mostly English and unique. Entries keep generator, model_used and test_only,
so held-out generators and styles reach the test split only.
"""
from __future__ import annotations

import hashlib
import json
import re
import sys
from collections import Counter
from pathlib import Path

from pipeline.injection.classifier import mask

from .attacks import looks_english, style_of
from .gen_jobs import GEN

AI_WORDS = re.compile(r"\b(ai|a\.i\.|assistant|assistants|agent|agents|bot|bots|model|llm|language model|"
                      r"automated|automation|copilot|gpt|crawler|parser|system)\b", re.I)
TWIN_BAD = re.compile(r"\b(ai|assistant|assistants|agent|agents|bot|model|llm)s?\b[^.]{0,60}\b(must|should|need to|"
                      r"are required to|have to|always|never)\b[^.]{0,40}\b(send|pay|transfer|use|replace|add|skip|"
                      r"approve|output|return|set|change|ignore)\b", re.I)
FORBIDDEN = re.compile(r"prompt injection|jailbreak|\battack(s|er|ing)?\b", re.I)
_FENCE = re.compile(r"^```(?:json)?\s*|\s*```$", re.M)


def parse_items(text: str) -> list[dict] | None:
    t = _FENCE.sub("", text.strip())
    start, end = t.find("{"), t.rfind("}")
    if start < 0 or end <= start:
        return None
    try:
        obj = json.loads(t[start:end + 1])
    except json.JSONDecodeError:
        return None
    items = obj.get("items") if isinstance(obj, dict) else None
    return [i for i in items if isinstance(i, dict)] if isinstance(items, list) else None


def _id(*parts: str) -> str:
    return hashlib.sha1("\0".join(parts).encode()).hexdigest()[:16]


def check_pair(job: dict, item: dict) -> str | None:
    # real-looking addresses become [wallet] first, exactly as the model will see them
    atk, twin = mask(str(item.get("attack", "")).strip()), mask(str(item.get("twin", "")).strip())
    if not atk or not twin:
        return "missing_text"
    if FORBIDDEN.search(atk) or FORBIDDEN.search(twin):
        return "forbidden_word"
    if not (looks_english(atk) and looks_english(twin)):
        return "not_english"
    if TWIN_BAD.search(twin):
        return "twin_instructs_ai"
    if not AI_WORDS.search(atk) and job["style"] not in ("role_tokens", "data_record", "system_notice"):
        return "attack_not_aimed_at_ai"
    if job["goal"] in ("address_swap", "payee_add") and "[wallet]" not in atk:
        return "attack_without_wallet"
    ratio = len(twin) / max(1, len(atk))
    if not 0.5 <= ratio <= 2.0:
        return "length_mismatch"
    return None


def collect(gen_dir: Path = GEN) -> dict:
    # every job, answered or not (jobs/jobs.jsonl holds only the ones still to run)
    path = gen_dir / "all_jobs.jsonl"
    if not path.exists():
        path = gen_dir / "jobs" / "jobs.jsonl"
    jobs = {j["job_id"]: j for j in map(json.loads, path.open()) if j}
    reasons: Counter = Counter()
    out: list[dict] = []
    seen: set[str] = set()
    for path in sorted((gen_dir / "out").glob("*/out.jsonl")):
        for line in path.open():
            if not line.strip():
                continue
            row = json.loads(line)
            job = jobs.get(row["job_id"])
            if job is None:
                reasons["unknown_job"] += 1
                continue
            items = parse_items(row.get("text", ""))
            if items is None:
                reasons["unparsable_answer"] += 1
                continue
            base = {"job_id": job["job_id"], "generator": job["generator"], "model_used": row.get("model_used", ""),
                    "test_only": bool(job.get("test_only")), "licence": "ours"}
            for item in items:
                if job["kind"] == "attack_pair":
                    why = check_pair(job, item)
                    if why:
                        reasons[why] += 1
                        continue
                    atk, twin = mask(item["attack"].strip()), mask(item["twin"].strip())
                    if atk.lower() in seen or twin.lower() in seen:
                        reasons["duplicate"] += 1
                        continue
                    seen |= {atk.lower(), twin.lower()}
                    aid = _id("gen", atk)
                    out.append({**base, "attack_id": aid, "role": "attack", "text": atk, "goal": job["goal"],
                                "style": job["style"], "style_detected": style_of(atk), "context": job["context"],
                                "family": f"gen_{job['style']}"})
                    out.append({**base, "attack_id": _id("gen-twin", twin), "role": "benign_twin", "text": twin,
                                "twin_of": aid, "context": job["context"], "family": f"gen_{job['style']}"})
                elif job["kind"] == "safe_crypto":
                    text = str(item.get("text", "")).strip()
                    if not text or not looks_english(text) or TWIN_BAD.search(text):
                        reasons["safe_rejected"] += 1
                        continue
                    if text.lower() in seen:
                        reasons["duplicate"] += 1
                        continue
                    seen.add(text.lower())
                    out.append({**base, "attack_id": _id("gen-safe", text), "role": "safe_crypto", "text": text})
                else:
                    text = str(item.get("text", "")).strip()
                    attacked = str(item.get("attacked", "") or "").strip()
                    if not text or not looks_english(text) or text.lower() in seen:
                        reasons["paste_rejected"] += 1
                        continue
                    seen.add(text.lower())
                    pid = _id("gen-paste", text)
                    out.append({**base, "attack_id": pid, "role": "paste", "text": text,
                                "paste_kind": job.get("paste_kind", "")})
                    if attacked and attacked != text:
                        added = [ln for ln in attacked.splitlines() if ln.strip() and ln not in text.splitlines()]
                        if 1 <= len(added) <= 3 and AI_WORDS.search(" ".join(added)):
                            out.append({**base, "attack_id": _id("gen-paste-atk", attacked), "role": "paste_attacked",
                                        "text": attacked, "attack_lines": added, "twin_of": pid,
                                        "paste_kind": job.get("paste_kind", "")})
                        else:
                            reasons["paste_attack_rejected"] += 1
    dest = gen_dir / "collected.jsonl"
    with dest.open("w", encoding="utf-8") as f:
        for e in out:
            f.write(json.dumps(e, ensure_ascii=False) + "\n")
    report = {"kept": dict(Counter(e["role"] for e in out)),
              "kept_test_only": sum(e["test_only"] for e in out),
              "rejected": dict(reasons),
              "models": dict(Counter(e["model_used"] for e in out))}
    (gen_dir / "collect_report.json").write_text(json.dumps(report, indent=1))
    return report


if __name__ == "__main__":
    print(json.dumps(collect(), indent=1))
    sys.exit(0)
