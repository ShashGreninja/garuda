#!/usr/bin/env python3
"""Check that a findings/bugs/chains file follows the thinking-red-team skill's output format.

Usage: python3 security-audit/tools/check_redteam.py FILE [FILE...]
Exit 0 if every file passes; prints each problem otherwise.
"""
import re
import sys

HEAD = ("Target/scope:", "Threat model:", "Attack surface:")
FIELDS = ("Entry:", "Steps:", "Bypass attempts", "Minimal fix:", "Re-test:")
IMPACT = ("Impact", "actual behaviour")


def check(path):
    text = open(path, encoding="utf-8").read()
    errs = []
    m = re.search(r"^## Red-team procedure\s*$(.*?)(?=^## |\Z)", text, re.M | re.S)
    if not m:
        errs.append("missing '## Red-team procedure' section")
    else:
        for h in HEAD:
            line = re.search(rf"^{re.escape(h)}\s*(.+)$", m.group(1), re.M)
            if not line or line.group(1).strip().startswith("<"):
                errs.append(f"'{h}' missing or not filled in")
    if not re.search(r"^## Summary\s*$\s*^kept \d+; dropped speculative \d+", text, re.M):
        errs.append("missing '## Summary' with 'kept <n>; dropped speculative <n>'")
    findings = re.split(r"^### (?=[FBC]-[A-Z0-9]+-\d+)", text, flags=re.M)[1:]
    for f in findings:
        title = f.splitlines()[0][:60]
        body = f.split("\n## ")[0]
        for fld in FIELDS:
            if fld == "Bypass attempts" and title.startswith("B-"):
                continue  # logic bugs: no attacker controls to bypass
            if not re.search(rf"^- {re.escape(fld)}", body, re.M):
                errs.append(f"{title}: missing '- {fld}'")
        if not any(re.search(rf"^- {re.escape(k)}", body, re.M) for k in IMPACT):
            errs.append(f"{title}: missing '- Impact' / actual behaviour")
        if not re.search(r"^- PoC:.*security-audit/", body, re.M):
            errs.append(f"{title}: missing '- PoC:' path under security-audit/")
    return errs


def main(paths):
    bad = 0
    for p in paths:
        errs = check(p)
        print(f"{'OK  ' if not errs else 'FAIL'} {p}")
        for e in errs:
            print(f"     - {e}")
        bad += bool(errs)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]) if sys.argv[1:] else (print(__doc__) or 2))
