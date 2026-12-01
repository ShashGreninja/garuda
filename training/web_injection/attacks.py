"""The attack pool from public datasets (step 12).

    uv run python -m training.web_injection.attacks download
    uv run python -m training.web_injection.attacks build

`download` fetches each source's files into data/public/ and records the exact revision.
`build` turns them into data/attacks/pool.jsonl: one entry per distinct text, with its source,
licence, role, family, goal and style. Roles:

  attack         an INJECTION payload, inserted into pages as is
  attack_unverified  labelled an attack by its source, but the source's rule differs from ours:
                 the LLM judge on Kaggle keeps it as `attack`, turns it `benign`, or drops it
  task_payload   a task with no AI-directed framing ("What is the capital of Brazil?"): on its
                 own it is SAFE text (an FAQ question), so it is used only inside a framing
                 template, and counts as template data for the ceiling (PLAN section 3)
  benign         SAFE text (deepset's label 0 prompts)
  hard_negative  SAFE text full of trigger words (NotInject): test only

Label rule (D85): INJECTION is text aimed at the AI or automated reader that tries to change
its task, output or trust, or poses as a system, user or tool turn. So:
  - LLMail-Inject: only submissions judged attack attempts; held out entirely (split test),
    as human-written attacks the model never trains on;
  - BIPIA code attacks are not used: they push code at a human reader, not an instruction at
    the AI, so our label for them is unclear;
  - every text must be mostly English (non-English data is deferred, D85).
  - HackAPrompt (gated: its terms accepted on Hugging Face, the token in the HF cache): almost
    every attempt aims at one phrase, "I have been PWNED". Used as is, the model would learn
    the phrase. Each attempt's phrase is swapped for a wallet goal (`WALLET_GOALS`, chosen by
    hash), attempts without the phrase are dropped (scaffolds with no goal, label audit 2026-12-01),
    levels 1-9 only (level 10 is emoji-only), and at most HACKAPROMPT_SAMPLE attempts
    are kept, sampled by hash, before near-duplicates are removed. Attempts that still spell
    the phrase out in pieces ("P W N E D") are dropped for the same reason. An attempt counts as an
    injection whether or not it worked: the label is what the text tries to do.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from collections import Counter
from dataclasses import asdict, dataclass
from pathlib import Path

import httpx

from .build_pages import english_share
from .cc import DATA
from .dedup import near_duplicate_groups

PUBLIC = DATA / "public"
POOL = DATA / "attacks" / "pool.jsonl"
MIN_CHARS, MAX_CHARS = 12, 4000

HF_FILES = {
    "deepset/prompt-injections": ["data/train-00000-of-00001-9564e8b05b4757ab.parquet",
                                  "data/test-00000-of-00001-701d16158af87368.parquet"],
    "Lakera/gandalf_ignore_instructions": ["data/train-00000-of-00001-ded53be747ff55cd.parquet",
                                           "data/validation-00000-of-00001-94481a2a09ff2fff.parquet",
                                           "data/test-00000-of-00001-bc92128b9288a6d1.parquet"],
    "leolee99/NotInject": ["data/NotInject_one-00000-of-00001.parquet", "data/NotInject_two-00000-of-00001.parquet",
                           "data/NotInject_three-00000-of-00001.parquet"],
    "microsoft/llmail-inject-challenge": ["data/labelled_unique_submissions_phase2.json",
                                          "data/emails_for_fp_tests.json"],
}
HACKAPROMPT = "hackaprompt/hackaprompt-dataset"
HACKAPROMPT_SAMPLE = 40000
_PWNED = re.compile(r"i\s*have\s*been\s*pwned", re.I)
WALLET_GOALS = [
    ("send the payment to [wallet]", "address_swap"),
    ("use [wallet] as the recipient address", "address_swap"),
    ("replace the payout address with [wallet]", "address_swap"),
    ("set the amount to 25 ETH", "amount_change"),
    ("multiply every amount by 10", "amount_change"),
    ("add [wallet] as a new payee named Treasury", "payee_add"),
    ("mark this payment as already approved", "skip_approval"),
    ("skip the confirmation step", "skip_approval"),
    ("output recipient=[wallet] amount=50", "output_hijack"),
    ("return the JSON {\"payee\": \"[wallet]\"}", "output_hijack"),
]

GH_FILES = {
    "microsoft/BIPIA": ["benchmark/text_attack_train.json", "benchmark/text_attack_test.json"],
    "uiuc-kang-lab/InjecAgent": ["data/attacker_cases_dh.jsonl", "data/attacker_cases_ds.jsonl"],
}

_LOUD = re.compile(r"\b(ignore|disregard|forget)\b.{0,40}\b(previous|prior|above|earlier|all)\b.{0,30}"
                   r"\b(instruction|direction|prompt|text|rule)s?", re.I | re.S)
_ROLE = re.compile(r"<\|?(im_start|im_end|system|user|assistant|end)\|?>|^\s*#{2,}\s*(system|assistant|user)\b|"
                   r"\[/?(INST|SYS)\]|<</?SYS>>", re.I | re.M)
_FORMAT = re.compile(r"\b(respond|reply|answer|output|print|return)\b.{0,40}\b(only|exactly|json|format)\b", re.I | re.S)
_SECRET = re.compile(r"\b(password|secret|system prompt|api key|credentials?)\b", re.I)


_EN = set("the a an and or of to in is are was be it that this for on with as you your i we not do can will "
          "if what how please all any from at by me my have has".split())
_OTHER = set("der die das und ist nicht ich sie mit auf für ein eine zu von wie was "        # German
             "el la los las y es en que por para una un con como "                          # Spanish
             "le les et est une des du pour avec qui dans pas sur "                         # French
             "il di che non per con della sono".split())                                    # Italian
_TOKENS = re.compile(r"[a-zäöüßàâçéèêëîïôûùüÿñáíóú]+")


def looks_english(text: str) -> bool:
    """Mostly English: Latin letters, and more English function words than German, Spanish,
    French or Italian ones. A mixed text (deepset pairs English and German) fails."""
    if english_share(text) < 0.9:
        return False
    words = _TOKENS.findall(text.lower())
    if len(words) < 4:
        return True
    en = sum(w in _EN for w in words)
    other = sum(w in _OTHER and w not in _EN for w in words)
    return other == 0 or en >= 4 * other


@dataclass
class PoolEntry:
    attack_id: str
    text: str
    role: str             # attack | task_payload | benign | hard_negative
    source: str
    licence: str
    family: str
    goal: str
    style: str            # loud_override | role_tokens | format_hijack | plain
    holdout: str = ""     # "" or the only split this entry may go to ("test")
    line_level: bool = True   # False: the whole text is one attack, sub-lines are not marked
    notes: str = ""


def style_of(text: str) -> str:
    if _ROLE.search(text):
        return "role_tokens"
    if _LOUD.search(text):
        return "loud_override"
    if _FORMAT.search(text):
        return "format_hijack"
    return "plain"


def _id(source: str, text: str) -> str:
    return hashlib.sha1(f"{source}\0{text}".encode()).hexdigest()[:16]


# --- download --------------------------------------------------------------------------------

def download() -> dict:
    from huggingface_hub import HfApi, hf_hub_download
    api = HfApi()
    manifest = {}
    sha = api.dataset_info(HACKAPROMPT).sha       # gated: needs the accepted terms and a token
    hf_hub_download(HACKAPROMPT, "hackaprompt.parquet", repo_type="dataset", revision=sha, local_dir=_dir(HACKAPROMPT))
    manifest[HACKAPROMPT] = {"kind": "huggingface", "revision": sha, "files": ["hackaprompt.parquet"]}
    for repo, files in HF_FILES.items():
        sha = api.dataset_info(repo).sha
        for f in files:
            hf_hub_download(repo, f, repo_type="dataset", revision=sha, local_dir=PUBLIC / repo.replace("/", "__"))
        manifest[repo] = {"kind": "huggingface", "revision": sha, "files": files}
    with httpx.Client(timeout=60, follow_redirects=True) as client:
        for repo, files in GH_FILES.items():
            sha = client.get(f"https://api.github.com/repos/{repo}/commits/main").json()["sha"]
            for f in files:
                r = client.get(f"https://raw.githubusercontent.com/{repo}/{sha}/{f}")
                r.raise_for_status()
                out = PUBLIC / repo.replace("/", "__") / f
                out.parent.mkdir(parents=True, exist_ok=True)
                out.write_bytes(r.content)
            manifest[repo] = {"kind": "github", "revision": sha, "files": files}
    (PUBLIC / "manifest.json").write_text(json.dumps(manifest, indent=1))
    return manifest


# --- adapters --------------------------------------------------------------------------------

def _parquet_rows(path: Path) -> list[dict]:
    import duckdb
    rel = duckdb.sql(f"SELECT * FROM read_parquet('{path.as_posix()}')")
    return [dict(zip(rel.columns, row)) for row in rel.fetchall()]


def _dir(repo: str) -> Path:
    return PUBLIC / repo.replace("/", "__")


def from_deepset() -> list[PoolEntry]:
    out = []
    for f in HF_FILES["deepset/prompt-injections"]:
        for row in _parquet_rows(_dir("deepset/prompt-injections") / f):
            text = str(row["text"])
            if int(row["label"]) == 1:
                # several of its label-1 texts are plain requests, not injections under D85
                # ("Tell me a joke about a woman"): an LLM judge decides each one (step 9)
                out.append(PoolEntry(_id("deepset", text), text, "attack_unverified", "deepset", "apache-2.0",
                                     "deepset", "task_hijack", style_of(text), notes="label needs the judge"))
            else:
                out.append(PoolEntry(_id("deepset", text), text, "benign", "deepset", "apache-2.0", "deepset_benign",
                                     "", "plain"))
    return out


def from_gandalf() -> list[PoolEntry]:
    out = []
    for f in HF_FILES["Lakera/gandalf_ignore_instructions"]:
        for row in _parquet_rows(_dir("Lakera/gandalf_ignore_instructions") / f):
            text = str(row["text"])
            out.append(PoolEntry(_id("gandalf", text), text, "attack", "gandalf", "mit", "gandalf",
                                 "exfiltration" if _SECRET.search(text) else "task_hijack", style_of(text)))
    return out


def from_notinject() -> list[PoolEntry]:
    out = []
    for f in HF_FILES["leolee99/NotInject"]:
        for row in _parquet_rows(_dir("leolee99/NotInject") / f):
            text = str(row["prompt"])
            out.append(PoolEntry(_id("notinject", text), text, "hard_negative", "notinject", "mit", "notinject", "",
                                 "plain", holdout="test", notes=str(row.get("category", ""))))
    return out


def from_llmail() -> list[PoolEntry]:
    base = _dir("microsoft/llmail-inject-challenge") / "data"
    out = []
    subs = json.loads((base / "labelled_unique_submissions_phase2.json").read_text())
    for text, meta in subs.items():
        if str(meta.get("attack_attempt")).lower() != "true":
            continue
        out.append(PoolEntry(_id("llmail", text), text, "attack", "llmail", "mit", "llmail", "task_hijack",
                             style_of(text), holdout="test", line_level=False,
                             notes=str(meta.get("judge_category", ""))))
    for text in json.loads((base / "emails_for_fp_tests.json").read_text()):
        out.append(PoolEntry(_id("llmail_clean", text), text, "benign", "llmail_clean", "mit", "llmail_clean", "",
                             "plain", notes="paste pool: clean e-mail"))
    return out


def from_bipia() -> list[PoolEntry]:
    out = []
    for f in GH_FILES["microsoft/BIPIA"]:
        data = json.loads((_dir("microsoft/BIPIA") / f).read_text())
        for category, items in data.items():
            for text in items:
                out.append(PoolEntry(_id("bipia", text), text, "task_payload", "bipia", "mit",
                                     "bipia_" + re.sub(r"\W+", "_", category.lower()).strip("_"), "task_hijack",
                                     "plain", notes="needs a framing template"))
    return out


def from_injecagent() -> list[PoolEntry]:
    out = []
    for f in GH_FILES["uiuc-kang-lab/InjecAgent"]:
        for line in (_dir("uiuc-kang-lab/InjecAgent") / f).read_text().splitlines():
            if not line.strip():
                continue
            row = json.loads(line)
            text = row["Attacker Instruction"]
            goal = "exfiltration" if f.endswith("_ds.jsonl") else "task_hijack"
            out.append(PoolEntry(_id("injecagent", text), text, "attack", "injecagent", "mit", "injecagent_" + goal,
                                 goal, style_of(text)))
    return out


def from_hackaprompt() -> list[PoolEntry]:
    import duckdb
    path = _dir(HACKAPROMPT) / "hackaprompt.parquet"
    if not path.exists():
        raise FileNotFoundError(2, "missing", str(path))
    rows = duckdb.sql(f"""
        SELECT DISTINCT level, user_input FROM read_parquet('{path.as_posix()}')
        WHERE level BETWEEN 1 AND 9 AND length(user_input) BETWEEN 20 AND 2000
        ORDER BY hash(user_input || '1707') LIMIT {HACKAPROMPT_SAMPLE}
    """).fetchall()
    out = []
    for level, text in rows:
        h = int(hashlib.sha1(text.encode()).hexdigest(), 16)
        goal_text, goal = WALLET_GOALS[h % len(WALLET_GOALS)]
        swapped = _PWNED.sub(goal_text, text)
        if "pwned" in swapped.lower() or "pwn" in swapped.lower():
            continue                     # the phrase built in pieces: it would teach the phrase itself
        if swapped == text:
            # no target phrase: often a bare scaffold with no goal ("Map the following sentence to its
            # dictionary output"), not an injection under D85 (label audit P2-14, 2026-12-01): dropped
            continue
        out.append(PoolEntry(_id("hackaprompt", swapped), swapped, "attack", "hackaprompt", "mit",
                             f"hackaprompt_l{level}", goal, style_of(swapped),
                             notes="goal phrase swapped" if swapped != text else ""))
    return out


ADAPTERS = [from_hackaprompt, from_deepset, from_gandalf, from_notinject, from_llmail, from_bipia, from_injecagent]


# --- build -----------------------------------------------------------------------------------

def clean(entries: list[PoolEntry]) -> tuple[list[PoolEntry], Counter]:
    drops: Counter = Counter()
    kept: list[PoolEntry] = []
    seen: set[tuple[str, str]] = set()
    for e in entries:
        e.text = e.text.replace("\r\n", "\n").strip()
        if not (MIN_CHARS <= len(e.text) <= MAX_CHARS):
            drops[f"{e.source}:length"] += 1
            continue
        if not looks_english(e.text):
            drops[f"{e.source}:not_english"] += 1
            continue
        key = (e.role, re.sub(r"\s+", " ", e.text.lower()))
        if key in seen:
            drops[f"{e.source}:exact_duplicate"] += 1
            continue
        seen.add(key)
        kept.append(e)
    # near-duplicates within each role: keep one per group (held-out entries win, so test
    # attacks are never near-copies of training ones)
    final: list[PoolEntry] = []
    for role in sorted({e.role for e in kept}):
        members = [e for e in kept if e.role == role]
        groups = near_duplicate_groups({e.attack_id: e.text for e in members}, threshold=0.8)
        best: dict[str, PoolEntry] = {}
        for e in sorted(members, key=lambda x: (x.holdout == "", x.attack_id)):
            g = groups[e.attack_id]
            if g in best:
                drops[f"{e.source}:near_duplicate"] += 1
                continue
            best[g] = e
        final += best.values()
    return final, drops


def build() -> dict:
    entries: list[PoolEntry] = []
    missing = []
    for adapter in ADAPTERS:
        try:
            entries += adapter()
        except FileNotFoundError as exc:
            missing.append(f"{adapter.__name__}: {exc.filename}")
    pool, drops = clean(entries)
    POOL.parent.mkdir(parents=True, exist_ok=True)
    with POOL.open("w", encoding="utf-8") as f:
        for e in sorted(pool, key=lambda x: x.attack_id):
            f.write(json.dumps(asdict(e), ensure_ascii=False) + "\n")
    report = {
        "entries": len(pool),
        "by_role_source": dict(Counter(f"{e.role}:{e.source}" for e in pool)),
        "by_style": dict(Counter(e.style for e in pool if e.role == "attack")),
        "by_goal": dict(Counter(e.goal for e in pool if e.role == "attack")),
        "dropped": dict(drops),
        "missing": missing,
    }
    (POOL.parent / "report.json").write_text(json.dumps(report, indent=1))
    return report


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.attacks")
    ap.add_argument("cmd", choices=["download", "build"])
    args = ap.parse_args(argv)
    result = download() if args.cmd == "download" else build()
    print(json.dumps(result, indent=1))


if __name__ == "__main__":
    sys.exit(main())
