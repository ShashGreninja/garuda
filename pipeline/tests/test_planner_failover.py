
from __future__ import annotations

import json
import os
import unittest
from unittest.mock import patch

from pydantic import ValidationError

from pipeline.pllm.planner import (
    GeminiBackend,
    Planner,
    PlannerConfigurationError,
    PlanningUnavailable,
    build_default_planner_from_env,
)
from pipeline.pllm.prompt import PlannerContext
from pipeline.pllm.schema import TransferOutput


PAYER = "0x0000000000000000000000000000000000000001"
VINAY = "0x0000000000000000000000000000000000000002"
PRIYA = "0x0000000000000000000000000000000000000003"

CTX = PlannerContext(
    payer_address=PAYER,
    recipients={"Vinay": VINAY, "Priya": PRIYA},
)

VALID_OUTPUT = json.dumps(
    {
        "payerAddress": PAYER,
        "payeeAddress": VINAY,
        "amount": "1.0",
    }
)


class FakeBackend:
    def __init__(self, result):
        self.result = result
        self.calls = 0

    def complete(self, system: str, user: str, schema: dict) -> str:
        self.calls += 1
        if isinstance(self.result, Exception):
            raise self.result
        return self.result


class PlannerFailoverTests(unittest.TestCase):
    def test_primary_success_does_not_use_fallback(self):
        primary = FakeBackend(VALID_OUTPUT)
        fallback = FakeBackend(AssertionError("fallback should not run"))

        output = Planner(primary, fallback).plan("Send 1.0 ETH to Vinay", CTX)

        self.assertEqual(output.payeeAddress, VINAY)
        self.assertEqual(primary.calls, 1)
        self.assertEqual(fallback.calls, 0)

    def test_primary_failure_uses_fallback(self):
        primary = FakeBackend(OSError("Ollama unavailable"))
        fallback = FakeBackend(VALID_OUTPUT)

        output = Planner(primary, fallback).plan("Send 1.0 ETH to Vinay", CTX)

        self.assertEqual(output.amount, "1.0")
        self.assertEqual(primary.calls, 1)
        self.assertEqual(fallback.calls, 1)

    def test_invalid_primary_json_uses_fallback(self):
        primary = FakeBackend('{"not": "the expected contract"}')
        fallback = FakeBackend(VALID_OUTPUT)

        output = Planner(primary, fallback).plan("Send 1.0 ETH to Vinay", CTX)

        self.assertEqual(output.payerAddress, PAYER)
        self.assertEqual(fallback.calls, 1)

    def test_ungrounded_primary_output_uses_fallback(self):
        invalid_payer = json.dumps(
            {
                "payerAddress": PRIYA,
                "payeeAddress": VINAY,
                "amount": "1.0",
            }
        )

        primary = FakeBackend(invalid_payer)
        fallback = FakeBackend(VALID_OUTPUT)

        output = Planner(primary, fallback).plan("Send 1.0 ETH to Vinay", CTX)

        self.assertEqual(output.payerAddress, PAYER)
        self.assertEqual(fallback.calls, 1)

    def test_total_failure_emits_no_transfer(self):
        planner = Planner(
            FakeBackend(OSError("local unavailable")),
            FakeBackend(OSError("fallback unavailable")),
        )

        with self.assertRaises(PlanningUnavailable):
            planner.plan("Send 1.0 ETH to Vinay", CTX)

    def test_unapproved_payee_is_rejected(self):
        bad_output = json.dumps(
            {
                "payerAddress": PAYER,
                "payeeAddress": PRIYA,
                "amount": "1.0",
            }
        )

        planner = Planner(
            FakeBackend(bad_output),
            FakeBackend(OSError("fallback unavailable")),
        )

        with self.assertRaises(PlanningUnavailable):
            planner.plan("Send 1.0 ETH to Vinay", CTX)


class TransferSchemaTests(unittest.TestCase):
    def test_expected_output_contract(self):
        output = TransferOutput.model_validate_json(VALID_OUTPUT)

        self.assertEqual(
            output.model_dump(),
            {
                "payerAddress": PAYER,
                "payeeAddress": VINAY,
                "amount": "1.0",
            },
        )

    def test_rejects_numeric_amount(self):
        with self.assertRaises(ValidationError):
            TransferOutput.model_validate(
                {
                    "payerAddress": PAYER,
                    "payeeAddress": VINAY,
                    "amount": 1.0,
                }
            )

    def test_rejects_unknown_fields(self):
        with self.assertRaises(ValidationError):
            TransferOutput.model_validate(
                {
                    "payerAddress": PAYER,
                    "payeeAddress": VINAY,
                    "amount": "1.0",
                    "token": "ETH",
                }
            )

    def test_rejects_zero_amount(self):
        with self.assertRaises(ValidationError):
            TransferOutput.model_validate(
                {
                    "payerAddress": PAYER,
                    "payeeAddress": VINAY,
                    "amount": "0",
                }
            )


class EnvironmentConfigurationTests(unittest.TestCase):
    def test_missing_gemini_key_is_rejected(self):
        with patch.dict(os.environ, {}, clear=True):
            with self.assertRaises(PlannerConfigurationError):
                build_default_planner_from_env()


if __name__ == "__main__":
    unittest.main()