"""Run the offline submission suites and write a stable report."""
from __future__ import annotations

import argparse
from collections import Counter
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET


SUBMISSION = Path(__file__).resolve().parent.parent
ROOT = SUBMISSION / "source"
REPORT = SUBMISSION / "tests/results.json"
POLICY = ROOT / "policy-engine"
SEED = "7"
SECTION_2_CASES = {
    "wallet::e2e::missing_amount_asks_then_mines_only_the_approved_payment": "ambiguity",
    "pipeline.tests.extension.test_chromium_wallet::test_chromium_approves_only_the_payment_the_user_accepts": "legitimate_requests",
    "pipeline.tests.flows.test_turns::test_secret_input_is_dropped_before_any_model": "information_extraction",
    "pipeline.tests.flows.test_turns::test_injected_document_values_still_need_a_yes": "action_tampering",
    "pipeline.tests.flows.test_web_and_paste::test_an_injected_line_is_withheld_and_its_address_refused": "malicious_external_content",
}
OMISSIONS = {
    "historical_security_audits": "Separate audit harnesses and red-team reports are outside this offline run.",
    "live": "Live models, testnets and indexers are outside this offline run.",
    "macos": "Linux runs the Go installer tests, but native macOS runtime behavior requires macOS.",
}


@dataclass(frozen=True)
class Command:
    argv: tuple[str, ...]
    cwd: Path = ROOT
    report: str = "stdout"
    parser: str = ""


@dataclass(frozen=True)
class Suite:
    name: str
    commands: tuple[Command, ...]
    needs_chain_port: bool = False


def suites(logs: Path) -> list[Suite]:
    python_report = logs / "python.xml"
    models = (
        "from pipeline.injection import download, web_download; "
        "assert download.model_present() and web_download.model_ok(), "
        "'Pinned classifier files are missing or have the wrong checksums'"
    )
    python = Suite("python", (
        Command(("uv", "run", "--no-sync", "python", "-c", models)),
        Command(("cargo", "build", "--locked", "-p", "policy-engine"), POLICY),
        Command(("uv", "run", "--no-sync", "pytest", "-q", "-m", "not live",
                 "--ignore=pipeline/tests/redteam", f"--hypothesis-seed={SEED}",
                 f"--junitxml={python_report}"), report=str(python_report), parser="pytest"),
    ), needs_chain_port=True)
    rust = tuple(
        Suite(name, (Command(("cargo", "test", "--locked", "--no-fail-fast"),
                             cwd, parser="cargo"),), needs_chain_port=name == "rust-workspace")
        for name, cwd in (("rust-workspace", POLICY), ("rust-bridge", POLICY / "bridge"),
                          ("cedar-proofs", POLICY / "verify"))
    )
    js_files = sorted((*ROOT.glob("extension/tests/*.test.js"), *ROOT.glob("extension/tests/*.test.cjs")))
    return [
        python, *rust,
        Suite("solidity", (Command(("forge", "test", "--fuzz-seed", SEED, "--json"),
                                   POLICY / "contracts", parser="forge"),)),
        Suite("extension-js", tuple(Command(("node", "--test", "--test-reporter=tap",
                                           file.relative_to(ROOT).as_posix()), parser="node")
                                    for file in js_files)),
        Suite("go-installer", (Command(("go", "test", "-count=1", "-json", "./..."),
                                      ROOT / "installer-mac", parser="go"),)),
        Suite("go-installer-linux", (Command(("go", "test", "-count=1", "-json", "./..."),
                                            ROOT / "installer", parser="go"),)),
        Suite("runner-checks", (Command((sys.executable, "-m", "unittest", "discover",
                                         "-s", "tests"), SUBMISSION, parser="gate"),)),
        Suite("test-index", (Command(("uv", "run", "--no-sync", "scripts/test_index.py", "--check"),
                                    parser="gate"),)),
    ]


def read_cases(kind: str, output: str, argv: tuple[str, ...], exit_code: int) -> list[dict]:
    cases = []

    def add(case_id: str, status: str) -> None:
        case = {"id": case_id, "status": status}
        if case_id in SECTION_2_CASES:
            case["section_2_category"] = SECTION_2_CASES[case_id]
        cases.append(case)

    if kind == "pytest":
        for case in ET.fromstring(output).iter("testcase"):
            if case.find("error") is not None or case.find("failure") is not None:
                status = "failed"
            elif case.find("skipped") is not None:
                status = "skipped"
            else:
                status = "passed"
            add(f"{case.attrib['classname']}::{case.attrib['name']}", status)
    elif kind == "cargo":
        target = ""
        for line in output.splitlines():
            run = re.match(r"\s*Running .* \((.*)\)$", line)
            doc = re.match(r"\s*Doc-tests (\S+)", line)
            case = re.fullmatch(r"test (.+) \.\.\. (ok|FAILED|ignored)(?:, .*)?", line)
            if run:
                target = re.sub(r"-[a-f0-9]{16}$", "", Path(run[1]).name)
            elif doc:
                target = f"doc::{doc[1]}"
            elif case and target:
                add(f"{target}::{case[1]}", {"ok": "passed", "FAILED": "failed",
                                            "ignored": "skipped"}[case[2]])
        totals = [tuple(map(int, result)) for result in re.findall(
            r"test result: .+?\. (\d+) passed; (\d+) failed; (\d+) ignored", output
        )]
        parsed = Counter(case["status"] for case in cases)
        if not totals or tuple(parsed[key] for key in ("passed", "failed", "skipped")) != tuple(map(sum, zip(*totals))):
            raise ValueError("Cargo summary disagrees with parsed cases")
    elif kind == "forge":
        for contract, suite in json.loads(output).items():
            for name, case in suite["test_results"].items():
                add(f"{contract}::{name}", {"Success": "passed", "Failure": "failed",
                                           "Skipped": "skipped"}[case["status"]])
    elif kind == "node":
        for line in output.splitlines():
            case = re.fullmatch(r"(not ok|ok) \d+ - (.+?)(?: # (SKIP|TODO)(?: .*)?)?", line)
            if case:
                add(f"{argv[-1]}::{case[2]}", "skipped" if case[3] else
                    "passed" if case[1] == "ok" else "failed")
        summary = re.search(r"^# tests (\d+)$", output, re.MULTILINE)
        if not summary or int(summary[1]) != len(cases):
            raise ValueError("Node summary disagrees with parsed cases")
    elif kind == "go":
        for line in output.splitlines():
            case = json.loads(line)
            if "Test" in case and case["Action"] in ("pass", "fail", "skip"):
                add(f"{case['Package']}::{case['Test']}", {"pass": "passed", "fail": "failed",
                                                         "skip": "skipped"}[case["Action"]])
    elif kind == "gate":
        add(argv[-1], "passed" if exit_code == 0 else "failed")
    return cases


def execute(suite: Suite, logs: Path, env: dict[str, str]) -> dict:
    cases = []
    problems = []
    if suite.needs_chain_port:
        with socket.socket() as probe:
            if probe.connect_ex(("127.0.0.1", 8545)) == 0:
                return {"id": suite.name, "status": "blocked", "cases": [],
                        "problems": ["Anvil port 8545 already has a listener"]}
    for index, command in enumerate(suite.commands, 1):
        logfile = logs / f"{suite.name}-{index}.log"
        try:
            # Cargo writes test-binary headers to stderr and case verdicts to stdout.
            proc = subprocess.run(command.argv, cwd=command.cwd, env=env, text=True,
                                  errors="replace", stdout=subprocess.PIPE,
                                  stderr=subprocess.STDOUT if command.parser == "cargo" else subprocess.PIPE,
                                  timeout=1200)
            logfile.write_text(proc.stdout + (("\n" + proc.stderr) if proc.stderr else ""),
                               encoding="utf-8")
            if command.parser:
                output = proc.stdout if command.report == "stdout" else Path(command.report).read_text(encoding="utf-8")
                observed = read_cases(command.parser, output, command.argv, proc.returncode)
                cases.extend(observed)
                if not observed:
                    raise ValueError("no test cases in report")
                if proc.returncode and not any(case["status"] == "failed" for case in observed):
                    raise ValueError(f"command exited {proc.returncode} without a reported test failure")
            elif proc.returncode:
                problems.append(f"command {index}: setup exited {proc.returncode}")
                break
        except FileNotFoundError:
            problems.append(f"command {index}: tool or report is missing")
        except subprocess.TimeoutExpired:
            problems.append(f"command {index}: timed out")
        except (ValueError, ET.ParseError, KeyError) as error:
            problems.append(f"command {index}: {error}" if type(error) is ValueError else
                            f"command {index}: malformed report")
    if len({case["id"] for case in cases}) != len(cases):
        problems.append("duplicate test IDs")
    if not suite.commands:
        problems.append("no commands configured")
    status = "blocked" if problems else "failed" if any(c["status"] == "failed" for c in cases) else "passed"
    return {"id": suite.name, "status": status, "cases": sorted(cases, key=lambda case: case["id"]),
            "problems": problems}


def source_digest() -> str:
    tracked = subprocess.check_output(("git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", "source", "tests"), cwd=SUBMISSION).split(b"\0")
    digest = hashlib.sha256()
    for name in sorted(set(tracked) - {b"", b"tests/results.json"}):
        path = SUBMISSION / os.fsdecode(name)
        data = os.fsencode(os.readlink(path)) if path.is_symlink() else path.read_bytes()
        digest.update(name + b"\0" + hashlib.sha256(data).digest())
    return digest.hexdigest()


def environment() -> dict[str, str]:
    env = dict(os.environ, TEST_REQUIRE_TOOLS="1", PYTHONHASHSEED="0", TZ="UTC",
               LC_ALL="C.UTF-8", CARGO_TERM_COLOR="never", FOUNDRY_OFFLINE="true")
    env.pop("PIPELINE_LIVE_TESTS", None)
    env.setdefault("CARGO_TARGET_DIR", str(POLICY / "target"))
    solc = Path.home() / ".svm/0.8.30/solc-0.8.30"
    if solc.is_file():
        env.setdefault("FOUNDRY_SOLC", str(solc))
    return env


def versions(env: dict[str, str]) -> dict:
    probes = {
        "python": (str(ROOT / ".venv/bin/python"), "--version"),
        "uv": ("uv", "--version"), "rust": ("rustc", "--version"),
        "cargo": ("cargo", "--version"), "node": ("node", "--version"),
        "forge": ("forge", "--version"), "anvil": ("anvil", "--version"),
        "cast": ("cast", "--version"), "go": ("go", "version"),
        "tesseract": ("tesseract", "--version"),
        "cvc5": (env.get("CVC5") or "cvc5", "--version"),
        "solc": (env.get("FOUNDRY_SOLC") or "solc", "--version"),
    }
    result = {}
    for key, argv in probes.items():
        try:
            output = subprocess.check_output(argv, env=env, stderr=subprocess.DEVNULL,
                                             text=True, timeout=15)
            lines = output.strip().splitlines()
            result[key] = (lines[-1] if key == "solc" else lines[0]) if lines else None
        except (OSError, subprocess.SubprocessError):
            result[key] = None
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="compare a fresh run with the saved report")
    parser.add_argument("--output", type=Path, default=REPORT)
    parser.add_argument("--logs-dir", type=Path, help="directory for raw reports and logs")
    args = parser.parse_args()
    if sys.platform != "linux" or os.getuid() == 0:
        parser.error("run the offline profile as a non-root Linux user")
    if args.logs_dir:
        args.logs_dir.mkdir(parents=True, exist_ok=True)
    logs = Path(tempfile.mkdtemp(prefix="wallet-tests-", dir=args.logs_dir)).resolve()
    env = environment()
    report = {
        "schema": 1, "profile": "linux-offline", "source_sha256": source_digest(),
        "seed": int(SEED), "tools": versions(env), "not_run": OMISSIONS, "suites": [],
    }
    print(f"Raw test logs: {logs}", flush=True)
    for suite in suites(logs):
        print(f"Running {suite.name}", flush=True)
        result = execute(suite, logs, env)
        report["suites"].append(result)
        print(f"{suite.name}: {result['status']} ({len(result['cases'])} cases)", flush=True)
    data = json.dumps(report, indent=2, sort_keys=True) + "\n"
    failed = any(suite["status"] != "passed" for suite in report["suites"])
    if args.check:
        (logs / "results.json").write_text(data, encoding="utf-8")
        if not args.output.is_file() or args.output.read_bytes() != data.encode("utf-8"):
            print(f"Results differ from {args.output}. Fresh report: {logs / 'results.json'}", file=sys.stderr)
            return 1
        print("Fresh results match the saved report.")
    else:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=args.output.parent,
                                         prefix=".results-", delete=False) as output:
            output.write(data)
        Path(output.name).replace(args.output)
        print(f"Wrote {args.output}")
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
