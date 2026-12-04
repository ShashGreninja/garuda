import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

from run import Command, Suite, environment, execute, main, read_cases


class ReportTests(unittest.TestCase):
    def test_node_uses_file_names_and_captures_failed_and_skipped_cases(self):
        output = "ok 1 - runs\nnot ok 2 - fails\nok 3 - omitted # SKIP absent\n# tests 3\n"
        cases = read_cases("node", output, ("node", "a.test.cjs"), 1)
        self.assertEqual(cases, [
            {"id": "a.test.cjs::runs", "status": "passed"},
            {"id": "a.test.cjs::fails", "status": "failed"},
            {"id": "a.test.cjs::omitted", "status": "skipped"},
        ])

    def test_cargo_ids_exclude_build_paths_and_binary_hashes(self):
        output = (
            " Running unittests src/main.rs (/tmp/cache/wallet-0123456789abcdef)\n"
            "test e2e::pending ... ok\n"
            "test tests::live ... ignored, live network\n"
            "test result: ok. 1 passed; 0 failed; 1 ignored\n"
        )
        self.assertEqual(read_cases("cargo", output, (), 0), [
            {"id": "wallet::e2e::pending", "status": "passed"},
            {"id": "wallet::tests::live", "status": "skipped"},
        ])

    def test_pytest_distinguishes_skips_from_failures(self):
        output = (
            '<testsuite><testcase classname="a" name="good"/>'
            '<testcase classname="a" name="bad"><error/></testcase>'
            '<testcase classname="a" name="skip"><skipped/></testcase></testsuite>'
        )
        self.assertEqual([case["status"] for case in read_cases("pytest", output, (), 1)],
                         ["passed", "failed", "skipped"])

    def test_a_failed_test_is_recorded_and_the_next_command_runs(self):
        failure = Command((sys.executable, "-c", "raise SystemExit(1)"), parser="gate")
        success = Command((sys.executable, "-c", "print('continued')"), parser="gate")
        with tempfile.TemporaryDirectory() as root:
            result = execute(Suite("sample", (failure, success)), Path(root), environment())
            self.assertEqual(result["status"], "failed")
            self.assertCountEqual([case["status"] for case in result["cases"]], ["failed", "passed"])
            self.assertIn("continued", (Path(root) / "sample-2.log").read_text())

    def test_a_missing_tool_or_empty_report_blocks_the_suite(self):
        with tempfile.TemporaryDirectory() as root:
            for command in (
                Command((str(Path(root) / "does-not-exist"),), parser="gate"),
                Command((sys.executable, "-c", "print('{}')"), parser="forge"),
            ):
                with self.subTest(command=command):
                    result = execute(Suite("sample", (command,)), Path(root), environment())
                    self.assertEqual(result["status"], "blocked")
                    self.assertEqual(result["cases"], [])

    def test_main_writes_a_failed_report_and_check_keeps_the_baseline(self):
        failure = Command((sys.executable, "-c", "raise SystemExit(1)"), parser="gate")
        with tempfile.TemporaryDirectory() as root:
            baseline = Path(root) / "results.json"
            argv = ["run.py", "--output", str(baseline), "--logs-dir", root]
            with patch("run.suites", return_value=[Suite("sample", (failure,))]), \
                    patch("run.source_digest", return_value="test"), \
                    patch("run.versions", return_value={}), patch.object(sys, "argv", argv):
                self.assertEqual(main(), 1)
                original = baseline.read_bytes()
                self.assertEqual(json.loads(original)["suites"][0]["status"], "failed")
                argv.append("--check")
                self.assertEqual(main(), 1)
                self.assertEqual(baseline.read_bytes(), original)

    def test_go_and_forge_parse_native_outcomes(self):
        go = json.dumps({"Package": "installer", "Test": "TestOpen", "Action": "pass"})
        forge = json.dumps({"Contract": {"test_results": {"testOpen()": {"status": "Success"}}}})
        self.assertEqual(read_cases("go", go, (), 0), [{"id": "installer::TestOpen", "status": "passed"}])
        self.assertEqual(read_cases("forge", forge, (), 0), [{"id": "Contract::testOpen()", "status": "passed"}])


if __name__ == "__main__":
    unittest.main()
