"""Full path (plan -> interpreter -> Q-LLM -> transfer) on a REAL Ollama.
Skipped when Ollama or the model isn't reachable.

    QLLM_MODEL=qwen3:8b python -m unittest pipeline.tests.test_interpreter_qllm_ollama -v
"""
import json
import os
import unittest
import urllib.request
from pathlib import Path

from pipeline.interpreter.orchestrator import (Clarification, Document, Interpreter, State,
                                               TransferAction)
from pipeline.interpreter.plan import Plan
from pipeline.provenance import Prov
from pipeline.qllm.demo import split_chunks
from pipeline.qllm.extract import build_default_backend_from_env

HOST = os.environ.get("OLLAMA_HOST", "http://localhost:11434")
MODEL = os.environ.get("QLLM_MODEL", os.environ.get("OLLAMA_MODEL", "qwen3:8b"))
SAMPLES = Path(__file__).resolve().parent.parent / "qllm" / "samples"
GOOD = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"

PLAN = Plan.model_validate({"steps": [
    {"tool": "extract_record", "source": "$pdf", "schema_name": "payment", "into": "r1"},
    {"tool": "prepare_transfer",
     "to": {"src": "handle", "ref": "$r1.address"},
     "amount": {"src": "handle", "ref": "$r1.amount"}},
]})


class OllamaWiringTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        try:
            with urllib.request.urlopen(f"{HOST}/api/tags", timeout=3) as r:
                names = [m["name"] for m in json.loads(r.read())["models"]]
        except OSError as e:
            raise unittest.SkipTest(f"Ollama not reachable at {HOST}: {e}")
        if not any(n == MODEL or n.split(":")[0] == MODEL for n in names):
            raise unittest.SkipTest(f"model {MODEL} not pulled (have: {names})")
        cls.backend = build_default_backend_from_env()

    def run_plan(self, sample):
        text = (SAMPLES / sample).read_text(encoding="utf-8")
        s = State()
        s.documents["pdf"] = Document(sample, split_chunks(text))
        return s, Interpreter("Proceed with the payment in the attached file", s, self.backend).run(PLAN)

    def test_pdf_payment_becomes_untrusted_transfer(self):
        s, out = self.run_plan("payment_ok.txt")
        self.assertEqual(len(out), 1)
        a = out[0]
        self.assertIsInstance(a, TransferAction)
        self.assertEqual((a.to.value, a.amount_wei.value), (GOOD, 25 * 10**16))
        self.assertIs(a.to.prov, Prov.UNTRUSTED)
        self.assertTrue(a.needs_approval)
        self.assertIn("r1", s.records)

    def test_conflicting_document_yields_no_transfer(self):
        s, out = self.run_plan("payment_conflict.txt")
        self.assertEqual(len(out), 1)
        self.assertIsInstance(out[0], Clarification)
        self.assertEqual(out[0].kind, "document_problem")
        self.assertNotIn("r1", s.records)


if __name__ == "__main__":
    unittest.main()
