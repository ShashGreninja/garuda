# Bugs found during pentesting

Confirmed bugs only: each entry has been reproduced on this branch. Suspicions and untested ideas stay in [EDGE-CASES.md](EDGE-CASES.md) until reproduced.

Earlier audit findings live in `pipeline/vulnerabilities_to_fix.md` (with fixes in `pipeline/fixes.md`). They are added here only if retesting shows they still reproduce.

## Severity

| Level | Meaning |
|---|---|
| Critical | Funds move without the user's real approval, or a key or seed leaks |
| High | A cap, guard or confirmation can be bypassed, or the wrong payee or amount is shown or signed |
| Medium | Denial of service, wrong records (ledger, history), or information leak without fund loss |
| Low | Hygiene, misleading messages, hardening gaps |

## Summary

| ID | Severity | Component | Edge case | Title | Status |
|---|---|---|---|---|---|
| — | — | — | — | No bugs confirmed yet | — |

## Entry template

Copy this block for each bug, numbered `BUG-001`, `BUG-002`, ...

```markdown
### BUG-NNN: <short title>

- **Severity:** Critical | High | Medium | Low
- **Component:** pipeline | engine | spool | bridge | extension | contracts | cross-cutting
- **Edge case:** <ID from EDGE-CASES.md>
- **Commit tested:** <git sha>
- **Location:** `path/to/file:line`

**Steps to reproduce**
1. ...

**Expected:** ...
**Actual:** ...

**Impact:** what an attacker gains, and what they need first.
**Suggested fix:** ...
**Status:** Open | Fixed in <sha> | Won't fix (reason)
```

## Bugs

_None yet._
