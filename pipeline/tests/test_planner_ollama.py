
"""P-LLM tests against a real Ollama model.

Run:
    OLLAMA_MODEL=qwen3:8b python -m unittest pipeline.tests.test_planner_ollama -v
"""
from __future__ import annotations

import json
import os
import unittest
import urllib.request

from pipeline.pllm.planner import OllamaBackend, Planner
from pipeline.pllm.prompt import PlannerContext
from pipeline.pllm.schema import TransferOutput


HOST = os.environ.get("OLLAMA_HOST", "http://localhost:11434")
MODEL = os.environ.get("OLLAMA_MODEL", "qwen3:8b")

PAYER = "0x0000000000000000000000000000000000000001"
VINAY = "0x0000000000000000000000000000000000000002"
PRIYA = "0x0000000000000000000000000000000000000003"

CTX = PlannerContext(
    payer_address=PAYER,
    recipients={
        "Vinay": VINAY,
        "Priya": PRIYA,
    },
)


class FallbackMustNotRun:
    def complete(self, system: str, user: str, schema: dict) -> str:
        raise AssertionError("Gemini fallback should not run when Ollama succeeds")


class OllamaPlannerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        try:
            with urllib.request.urlopen(f"{HOST}/api/tags", timeout=3) as response:
                names = [model["name"] for model in json.loads(response.read())["models"]]
        except OSError as exc:
            raise unittest.SkipTest(f"Ollama not reachable at {HOST}: {exc}")

        if not any(name == MODEL or name.split(":")[0] == MODEL for name in names):
            raise unittest.SkipTest(f"model {MODEL} not pulled (have: {names})")

        cls.planner = Planner(
            primary=OllamaBackend(model=MODEL, host=HOST),
            fallback=FallbackMustNotRun(),
        )

    def test_simple_send(self):
        transfer = self.planner.plan("Send 0.01 ETH to Vinay", CTX)

        self.assertIsInstance(transfer, TransferOutput)
        self.assertEqual(transfer.payerAddress, PAYER)
        self.assertEqual(transfer.payeeAddress, VINAY)
        self.assertEqual(transfer.amount, "0.01")


if __name__ == "__main__":
    unittest.main()