#!/usr/bin/env python3
"""Check that a defensive-review file is clearly marked REVIEW-ONLY and complete.

Usage: python3 security-audit/tools/check_review.py FILE [FILE...]
"""
import re
import sys

ITEM_FIELDS = ("Evidence level: REVIEW-ONLY (not executed)", "Confidence:", "Severity if confirmed:",
               "Control or rule:", "Code evidence:", "Why it fails:", "Consequence if confirmed:",
               "Already documented?:", "Test that would confirm it:", "Minimal fix:")


def check(path):
    t = open(path, encoding="utf-8").read()
    errs = []
    first = t.splitlines()[0] if t else ""
    if not (first.startswith("# ") and "DEFENSIVE REVIEW" in first):
        errs.append("title line must contain 'DEFENSIVE REVIEW'")
    if "> **REVIEW-ONLY.**" not in t:
        errs.append("missing the '> **REVIEW-ONLY.**' banner")
    m = re.search(r"^## Red-team procedure \(review mode\)\s*$(.*?)(?=^## |\Z)", t, re.M | re.S)
    if not m:
        errs.append("missing '## Red-team procedure (review mode)'")
    else:
        for h in ("Target/scope:", "Threat model:", "Attack surface:"):
            line = re.search(rf"^{re.escape(h)}\s*(.+)$", m.group(1), re.M)
            if not line or line.group(1).strip().startswith(("<", "...")):
                errs.append(f"'{h}' missing or not filled in")
    if re.search(r"^### [FB]-[A-Z0-9]+-\d+", t, re.M):
        errs.append("uses tested IDs (F-/B-) in a review file: use DR-")
    if re.search(r"\b(PASS-T|FAIL-T)\b", t):
        errs.append("uses tested verdicts (PASS-T/FAIL-T) in a review file")
    for item in re.split(r"^### (?=DR-[A-Z0-9]+-\d+)", t, flags=re.M)[1:]:
        title = item.splitlines()[0][:60]
        body = item.split("\n## ")[0]
        for f in ITEM_FIELDS:
            if not re.search(rf"^- {re.escape(f)}", body, re.M):
                errs.append(f"{title}: missing '- {f}'")
    for sec in ("## Review items", "## Controls that look sound on reading (REVIEW-ONLY)",
                "## Known limits checked by reading", "## Checklist rows"):
        if sec not in t:
            errs.append(f"missing section '{sec}'")
    if not re.search(r"^## Summary\s*$\s*^review items \d+; dropped as speculative \d+; executed tests: 0",
                     t, re.M):
        errs.append("missing '## Summary' line 'review items n; dropped as speculative n; executed tests: 0'")
    return errs


def main(paths):
    bad = 0
    for p in paths:
        e = check(p)
        print(f"{'OK  ' if not e else 'FAIL'} {p}")
        for x in e:
            print(f"     - {x}")
        bad += bool(e)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]) if sys.argv[1:] else (print(__doc__) or 2))
