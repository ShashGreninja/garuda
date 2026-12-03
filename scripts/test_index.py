"""Build docs/TEST-INDEX.md from the tests themselves (rules: docs/TESTING.md).

    uv run scripts/test_index.py           # write the index
    uv run scripts/test_index.py --check   # exit 1 if the committed index is stale (CI)

Python items come from pytest's own collection (markers: unit/integration/e2e, regression("id"), block("ID"), live).
Rust, Solidity and JavaScript tests are found by scanning sources for test attributes and tier/regression comments.
"""
from __future__ import annotations

import contextlib
import difflib
import io
import os
import re
import sys
from collections import defaultdict
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "docs/TEST-INDEX.md"
TIERS = ("unit", "integration", "e2e")

# Path prefix -> blocks, from the "Functional blocks" table in docs/TESTING.md. The longest matching prefix wins;
# `@pytest.mark.block(...)` or a `//! blocks:` header overrides it.
BLOCKS = {
    "pipeline/tests/catalog/": "PL-CAT", "pipeline/tests/core/": "PL-CORE", "pipeline/tests/test_planner_prompt.py": "PL-PLLM",
    "pipeline/tests/qllm/": "PL-QLLM", "pipeline/tests/interpreter/": "PL-INT", "pipeline/tests/gate/": "PL-GATE",
    "pipeline/tests/flows/": "PL-ORCH", "pipeline/tests/ingest/": "PL-READ", "pipeline/tests/paste/": "PL-READ",
    "pipeline/tests/web/": "PL-READ", "pipeline/tests/serve/": "PL-SERVE", "pipeline/tests/engine/": "PL-SERVE, PE-INPUT",
    "pipeline/tests/devtools/": "PL-DEV", "training/web_injection/tests/": "PL-TRAIN", "pipeline/tests/live/": "PL-PLLM, PL-QLLM",
    "policy-engine/proto/": "PE-PROTO",
    "policy-engine/engine/src/input/": "PE-INPUT", "policy-engine/engine/src/input/directory.rs": "PE-RESOLVE",
    **{f"policy-engine/engine/src/{f}.rs": "PE-RESOLVE" for f in ("resolve", "ens", "store")},
    **{f"policy-engine/engine/src/{f}.rs": "PE-POLICY" for f in ("policy", "caps", "password", "admin", "config")},
    "policy-engine/policy/": "PE-POLICY",
    **{f"policy-engine/engine/src/daemon/{f}.rs": "PE-SIGN" for f in ("sign", "tries")},
    **{f"policy-engine/engine/src/{f}.rs": "PE-SEND" for f in ("cast", "daemon/watch", "daemon/net")},
    "policy-engine/engine/tests/networks.rs": "PE-SEND",
    "policy-engine/engine/src/batch/": "PE-BATCH", "policy-engine/engine/src/multi/": "PE-BATCH",
    **{f"policy-engine/engine/src/daemon/{f}.rs": "PE-BATCH" for f in ("recurring", "autopay", "batch")},
    "policy-engine/contracts/": "PE-BATCH", "policy-engine/engine/tests/bytecode.rs": "PE-BATCH",
    **{f"policy-engine/engine/src/{f}.rs": "PE-HIST" for f in ("storage", "log", "query")},
    **{f"policy-engine/engine/src/daemon/{f}.rs": "PE-CHAIN" for f in ("indexer", "graphql", "activity")},
    "policy-engine/engine/tests/chain_sync": "PE-CHAIN",
    **{f"policy-engine/engine/src/{f}.rs": "PE-RATES" for f in ("rates", "tokens")},
    "policy-engine/engine/src/daemon/": "PE-DAEMON", "policy-engine/engine/tests/daemon.rs": "PE-DAEMON",
    "policy-engine/wallet/": "FE-WALLET",
    "policy-engine/wallet/src/helper.rs": "FE-SANDBOX", "policy-engine/wallet/tests/sandbox.rs": "FE-SANDBOX",
    "policy-engine/bridge/": "FE-BRIDGE",
    "extension/": "FE-EXT",
    "installer/": "IN-GARUDA",
    "pipeline/tests/mcp/": "FE-AGENT", "pipeline/tests/redteam/": "FE-AGENT",
    "policy-engine/telemetry/": "OBS", "installer-mac/": "IN-GARUDA-MAC", "pipeline/tests/core/test_telemetry.py": "OBS, PL-CORE",
    "pipeline/tests/serve/test_telemetry_serve.py": "OBS, PL-SERVE",
    "pipeline/tests/serve/test_agent_message.py": "FE-AGENT, PL-SERVE", "policy-engine/wallet/src/agent.rs": "FE-AGENT",
}
ALL_BLOCKS = ["PL-CAT", "PL-CORE", "PL-PLLM", "PL-QLLM", "PL-INT", "PL-GATE", "PL-ORCH", "PL-READ", "PL-SERVE", "PL-DEV", "PL-TRAIN",
              "PE-PROTO", "PE-INPUT", "PE-RESOLVE", "PE-POLICY", "PE-SIGN", "PE-SEND", "PE-BATCH", "PE-HIST", "PE-CHAIN",
              "PE-RATES", "PE-DAEMON", "FE-WALLET", "FE-SANDBOX", "FE-BRIDGE", "FE-EXT",
              "FE-AGENT", "OBS", "IN-GARUDA", "IN-GARUDA-MAC"]

# ponytail: needs are guessed per file from words in its (test) source; a helper in another file is missed.
NEEDS = {"anvil": r"\banvil\b", "cast": r'"cast"', "forge": r'"forge"', "curl": r'"curl"', "python3": r'"python3"',
         "tesseract": r"tesseract", "Chromium": r"(?i)playwright|chromium",
         "policy-engine binary": r"target/debug/policy-engine", "injection model": r'injection" / "models"|injection/models'}
REG_ID = re.compile(r"(?:pipeline |policy-engine )?[DI]\d+|BUG-\d+|PR #\d+")


def blocks_for(path: str, override: str | None) -> list[str]:
    if override:
        return [b.strip() for b in override.split(",") if b.strip()]
    best = max((p for p in BLOCKS if path.startswith(p)), key=len, default=None)
    return [b.strip() for b in BLOCKS[best].split(",")] if best else ["(none)"]


def reg_ids(text: str) -> list[str]:
    """Comma-separated groups; a pentest BUG id keeps the decision it belongs to ("D90 BUG-04")."""
    out = []
    for group in filter(None, (g.strip() for g in text.split(","))):
        ids = REG_ID.findall(group)
        bugs = [i for i in ids if i.startswith("BUG-")]
        rest = [i for i in ids if not i.startswith("BUG-")]
        out += [f"{rest[0]} {b}" for b in bugs] if bugs and len(rest) == 1 else ids or [group]
    return out


def needs_of(text: str) -> list[str]:
    return [k for k, rx in NEEDS.items() if re.search(rx, text)]


def test(lang, path, line, name, tier, regs=(), override=None, live=False, needs=(), note=""):
    return {"lang": lang, "path": path, "line": line, "name": name, "tier": tier or "untagged", "regs": sorted(set(regs)),
            "blocks": blocks_for(path, override), "live": live, "needs": sorted(set(needs)), "note": note}


# ---------- Python: pytest's collection, in process ----------

def python_tests() -> list[dict]:
    items = []

    class Collector:
        def pytest_itemcollected(self, item):  # before any conftest hook can drop or fail items
            items.append(item)

    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        rc = pytest.main(["--collect-only", "-q", "-p", "no:cacheprovider", "pipeline/tests", "training/web_injection/tests"],
                         plugins=[Collector()])
    if rc not in (0, 5):
        sys.exit(f"pytest collection failed ({rc}):\n{buf.getvalue()[-3000:]}")
    sources: dict[str, str] = {}
    grouped: dict[str, dict] = {}
    for it in items:
        path, line, _ = it.location
        path = path.replace("\\", "/")  # pytest uses the OS separator here
        node = it.nodeid.split("[", 1)[0]  # parametrized cases are one test
        marks = list(it.iter_markers())
        names = {m.name for m in marks}
        tier = next((m.name for m in marks if m.name in TIERS), None)  # nearest wins: a test's mark over its file's
        if path not in sources:
            sources[path] = (ROOT / path).read_text(errors="replace")
        t = grouped.get(node)
        if t is None:
            block = ", ".join(a for m in marks if m.name == "block" for a in m.args) or None
            t = grouped[node] = test("python", path, (line or 0) + 1, node.split("::", 1)[1], tier,
                                     override=block, live="live" in names, needs=needs_of(sources[path]))
            t["cases"] = 0
        t["cases"] += 1
        t["regs"] = sorted(set(t["regs"]) | {r for m in marks if m.name == "regression" for a in m.args for r in reg_ids(str(a))})
    for t in grouped.values():
        if t["cases"] > 1:
            t["note"] = f"{t['cases']} cases"
    return list(grouped.values())


# ---------- Rust, Solidity, JavaScript: source scans ----------

def header(text: str, key: str) -> str | None:
    m = re.search(rf"^//!?\s*{key}:\s*(.+)$", "\n".join(text.splitlines()[:15]), re.M)
    return m.group(1).strip() if m else None


def comment_block(lines: list[str], i: int) -> list[str]:
    """The attribute and comment lines directly above line i."""
    out = []
    while i > 0 and re.match(r"\s*(#\[|//)", lines[i - 1]):
        i -= 1
        out.append(lines[i].strip())
    return out


def regs_in(block: list[str]) -> list[str]:
    return [r for b in block if (m := re.match(r"//\s*regression:\s*(.+)", b)) for r in reg_ids(m.group(1))]


def rust_tests() -> list[dict]:
    out = []
    for f in sorted(ROOT.glob("policy-engine/**/*.rs")):
        rel = f.relative_to(ROOT).as_posix()
        if "/target/" in rel:
            continue
        text = f.read_text(errors="replace")
        if "#[test]" not in text and "::test]" not in text:
            continue
        lines = text.splitlines()
        in_tests_dir = "/tests/" in rel
        # In src/ a test is unit by location, unless its file is a test-only module with a header (wallet/src/e2e.rs).
        tier = header(text, "tier") or (None if in_tests_dir else "unit")
        needs = needs_of(text[max(text.find("#[cfg(test)]"), 0):] if not in_tests_dir else text)
        for i, ln in enumerate(lines):
            m = re.match(r"\s*(?:pub\s+)?(?:async\s+)?fn\s+(\w+)", ln)
            if not m:
                continue
            attrs = comment_block(lines, i)
            if not any(re.match(r"#\[(\w+::)?test\b", a) for a in attrs):
                continue
            out.append(test("rust", rel, i + 1, m.group(1), tier, regs_in(attrs), header(text, "blocks"),
                            live=any(a.startswith("#[ignore") for a in attrs), needs=needs))
    return out


def solidity_tests() -> list[dict]:
    out = []
    for f in sorted(ROOT.glob("policy-engine/contracts/test/*.t.sol")):
        rel, text = f.relative_to(ROOT).as_posix(), f.read_text(errors="replace")
        lines = text.splitlines()
        for i, ln in enumerate(lines):
            m = re.match(r"\s*function\s+(test\w*)\s*\(([^)]*)\)", ln)
            if m:
                out.append(test("solidity", rel, i + 1, m.group(1), header(text, "tier"), regs_in(comment_block(lines, i)),
                                header(text, "blocks"), needs=["forge"], note="fuzz" if m.group(2).strip() else ""))
    return out


def go_tests() -> list[dict]:
    out = []
    for f in sorted(ROOT.glob("installer-mac/**/*_test.go")):
        rel, text = f.relative_to(ROOT).as_posix(), f.read_text(errors="replace")
        lines = text.splitlines()
        for i, ln in enumerate(lines):
            m = re.match(r"func\s+(Test\w*)\s*\(\s*\w+\s+\*testing\.T\s*\)", ln)
            if m:
                out.append(test("go", rel, i + 1, m.group(1), header(text, "tier"), regs_in(comment_block(lines, i)),
                                header(text, "blocks"), needs=["go"]))
    return out


def js_tests() -> list[dict]:
    out = []
    for f in sorted(ROOT.glob("extension/tests/*.test.js")):
        rel, text = f.relative_to(ROOT).as_posix(), f.read_text(errors="replace")
        lines = text.splitlines()
        for i, ln in enumerate(lines):
            m = re.match(r"""\s*(?:test|it)\(\s*(["'`])(.+?)\1""", ln)
            if m:
                out.append(test("js", rel, i + 1, m.group(2), header(text, "tier"), regs_in(comment_block(lines, i)),
                                header(text, "blocks"), needs=["node"]))
    return out


def go_tests() -> list[dict]:
    out = []
    for f in sorted(ROOT.glob("installer/**/*_test.go")):
        rel, text = f.relative_to(ROOT).as_posix(), f.read_text(errors="replace")
        lines = text.splitlines()
        for i, ln in enumerate(lines):
            m = re.match(r"func\s+(Test\w*)\s*\(\s*\w+\s+\*testing\.T\s*\)", ln)
            if m:
                out.append(test("go", rel, i + 1, m.group(1), header(text, "tier"), regs_in(comment_block(lines, i)),
                                header(text, "blocks"), needs=["go"]))
    return out


# ---------- the index ----------

def cell(n: int) -> str:
    return str(n) if n else "—"


def esc(s: str) -> str:
    return s.replace("|", "\\|")


def render(tests: list[dict]) -> str:
    tests = sorted(tests, key=lambda t: (t["path"], t["line"], t["name"]))
    cols = (*TIERS, "untagged", "regression", "live")

    def counts(ts):
        c = defaultdict(int)
        for t in ts:
            c[t["tier"] if t["tier"] in TIERS else "untagged"] += 1
            c["regression"] += bool(t["regs"])
            c["live"] += t["live"]
        return c

    o = ["# Test index", "",
         "Generated by `scripts/test_index.py` — do not edit. Regenerate with `uv run scripts/test_index.py`; "
         "the rules, tiers and blocks are in `docs/TESTING.md`.", "",
         "A Python test is one test function (its parametrized cases are counted in Notes). `regression` and `live` "
         "are labels on top of a tier. \"Needs\" is a heuristic: tool names found in the test file's source.", "",
         "## Summary", "", "| Language | " + " | ".join(cols) + " | total |", "|---" * (len(cols) + 2) + "|"]
    for lang in ("python", "rust", "solidity", "js"):
        ts = [t for t in tests if t["lang"] == lang]
        c = counts(ts)
        o.append(f"| {lang} | " + " | ".join(cell(c[k]) for k in cols) + f" | {len(ts)} |")
    c = counts(tests)
    o.append("| **all** | " + " | ".join(cell(c[k]) for k in cols) + f" | {len(tests)} |")

    by_block = defaultdict(list)
    for t in tests:
        for b in t["blocks"]:
            by_block[b].append(t)
    rows = ALL_BLOCKS + sorted(set(by_block) - set(ALL_BLOCKS))
    o += ["", "## Blocks × tiers", "", "An empty cell (—) is a gap to fill or to justify. `frontend/ownrail/` (the website) "
          "is out of scope: not runtime, not tested.", "",
          "| Block | " + " | ".join(cols) + " |", "|---" * (len(cols) + 1) + "|"]
    for b in rows:
        c = counts(by_block[b])
        o.append(f"| [{b}](#{b.lower()}) | " + " | ".join(cell(c[k]) for k in cols) + " |")

    o += ["", "## Tests by block"]
    for b in rows:
        o += ["", f"### {b}", ""]
        if not by_block[b]:
            o.append("No tests.")
            continue
        o += ["| Test | Where | Tier | Regression | Needs | Notes |", "|---|---|---|---|---|---|"]
        for t in by_block[b]:
            notes = ", ".join(x for x in (t["note"], "live" if t["live"] else "") if x)
            o.append(f"| {esc(t['name'])} | `{t['path']}:{t['line']}` | {t['tier']} | {', '.join(t['regs'])} | "
                     f"{', '.join(t['needs'])} | {notes} |")

    ledger = defaultdict(list)
    for t in tests:
        for r in t["regs"]:
            ledger[r].append(t)
    o += ["", "## Regression ledger", ""]
    if not ledger:
        o.append("No regression tests tagged yet.")
    else:
        o += ["| Bug | Tests |", "|---|---|"]
        for r in sorted(ledger):
            o.append(f"| {esc(r)} | " + "<br>".join(f"{esc(t['name'])} (`{t['path']}:{t['line']}`)" for t in ledger[r]) + " |")

    live = [t for t in tests if t["live"]]
    o += ["", "## Live and manual tests", "", "Never run in CI. Run them by hand before a PR that touches their path "
          "(see `docs/TESTING.md`, Running).", "", "| Test | Where | Blocks |", "|---|---|---|"]
    o += [f"| {esc(t['name'])} | `{t['path']}:{t['line']}` | {', '.join(t['blocks'])} |" for t in live]
    return "\n".join(o) + "\n"


def selftest() -> None:
    """The parsing rules, checked on every run (so CI's --check runs them too)."""
    assert {b.strip() for v in BLOCKS.values() for b in v.split(",")} <= set(ALL_BLOCKS)
    assert reg_ids("D107 BUG-01") == ["D107 BUG-01"] and reg_ids("pipeline D25") == ["pipeline D25"]
    assert reg_ids("D90 BUG-04 BUG-06, I42") == ["D90 BUG-04", "D90 BUG-06", "I42"]
    assert reg_ids("D150, D154") == ["D150", "D154"]
    assert reg_ids("PR #78") == ["PR #78"] and reg_ids("odd") == ["odd"]
    assert blocks_for("policy-engine/engine/src/input/directory.rs", None) == ["PE-RESOLVE"]
    assert blocks_for("policy-engine/wallet/src/helper.rs", None) == ["FE-SANDBOX"]
    assert blocks_for("policy-engine/engine/src/daemon/sign.rs", "PE-PROTO, PL-CAT") == ["PE-PROTO", "PL-CAT"]
    src = ["}", "// regression: I48", "#[ignore]", "#[test]", "fn f() {}"]
    assert regs_in(comment_block(src, 4)) == ["I48"] and header("//! tier: integration\n", "tier") == "integration"


def main() -> int:
    selftest()
    os.chdir(ROOT)
    tests = python_tests() + rust_tests() + solidity_tests() + js_tests() + go_tests()
    text = render(tests)
    untagged = defaultdict(int)
    for t in tests:
        if t["tier"] not in TIERS:
            untagged[t["lang"]] += 1
    if untagged:
        print("untagged tests: " + ", ".join(f"{k} {v}" for k, v in sorted(untagged.items())), file=sys.stderr)
    if "--check" not in sys.argv[1:]:
        OUT.write_text(text, encoding="utf-8")
        print(f"wrote {OUT.relative_to(ROOT)}: {len(tests)} tests")
        return 0
    old = OUT.read_text(encoding="utf-8") if OUT.exists() else ""
    if old == text:
        print(f"{OUT.relative_to(ROOT)} is up to date ({len(tests)} tests)")
        return 0
    diff = list(difflib.unified_diff(old.splitlines(), text.splitlines(), "committed", "generated", lineterm="", n=0))
    print("\n".join(diff[:60]) + (f"\n... {len(diff) - 60} more diff lines" if len(diff) > 60 else ""))
    print(f"\n{OUT.relative_to(ROOT)} is stale: run `uv run scripts/test_index.py` and commit it.", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
