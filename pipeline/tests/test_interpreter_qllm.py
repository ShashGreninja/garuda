"""Interpreter <-> Q-LLM wiring, without needing a model.

`Tripwire` is not a fake LLM: it fails the test if the interpreter ever calls a
model, which proves a check fired before the Q-LLM was reached.
"""
import json
import unittest

from pydantic import ValidationError

from pipeline.interpreter.context import planner_view
from pipeline.interpreter.orchestrator import (Clarification, Document, Interpreter,
                                               PlanRejected, State, TransferAction)
from pipeline.interpreter.plan import Plan
from pipeline.provenance import Prov
from pipeline.qllm.extract import Extraction
from pipeline.qllm.schemas import PaymentRecord
from pipeline.qllm.validate import validate_payment

ADDR = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"
OTHER = "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359"
VINAY = "0x" + "11" * 20
SECRET = "SECRET-PDF-TEXT-1234"

EXTRACT = {"tool": "extract_record", "source": "$pdf", "schema_name": "payment", "into": "r1"}
PAY_R1 = {"tool": "prepare_transfer",
          "to": {"src": "handle", "ref": "$r1.address"},
          "amount": {"src": "handle", "ref": "$r1.amount"}}


class Tripwire:
    def complete(self, system, user, schema):
        raise AssertionError("the Q-LLM must not be called here")


def plan(*steps):
    return Plan.model_validate({"steps": list(steps)})


def state(chunks=None):
    s = State(contacts={"Vinay": VINAY})
    s.documents["pdf"] = Document("payment.pdf", chunks or [f"Wallet {ADDR} Amount 0.25 ETH {SECRET}"])
    return s


def record(**kw):
    base = dict(address=ADDR, amount="0.25", unit="ETH", name="Vinay")
    base.update(kw)
    ex = Extraction("payment", validate_payment(PaymentRecord(**base)), "payment.pdf", 0,
                    tainted=False)
    return ex.to_record()


class IsolationTests(unittest.TestCase):
    def test_planner_sees_names_only(self):
        view = json.dumps(planner_view(state()))
        for leaked in (SECRET, ADDR, VINAY, "payment.pdf"):
            self.assertNotIn(leaked, view)
        self.assertIn("Vinay", view)

    def test_document_text_stays_out_of_reprs(self):
        self.assertNotIn(SECRET, repr(state()))


class GuardTests(unittest.TestCase):
    def test_unknown_document_rejected(self):
        bad = dict(EXTRACT, source="$nope")
        with self.assertRaises(PlanRejected):
            Interpreter("pay", state(), Tripwire()).run(plan(bad))

    def test_no_backend_configured_rejected(self):
        with self.assertRaises(PlanRejected):
            Interpreter("pay", state()).run(plan(EXTRACT, PAY_R1))

    def test_contradictory_chunk_stops_before_the_model(self):
        s = state([f"Pay {ADDR} or maybe {OTHER}. 0.25 ETH"])
        out = Interpreter("pay", s, Tripwire()).run(plan(EXTRACT, PAY_R1))
        self.assertEqual(len(out), 1)
        self.assertIsInstance(out[0], Clarification)
        self.assertEqual(out[0].kind, "document_problem")
        self.assertNotIn("r1", s.records)

    def test_transfer_cannot_use_a_record_before_extraction(self):
        with self.assertRaises(PlanRejected):
            Interpreter("pay", state(), Tripwire()).run(plan(PAY_R1))

    def test_handle_cannot_be_overwritten(self):
        s = state()
        s.records["r1"] = record()
        with self.assertRaises(PlanRejected):
            Interpreter("pay", s, Tripwire()).run(plan(EXTRACT))

    def test_plan_schema_rejects_bad_extract_steps(self):
        for bad in (dict(EXTRACT, into="x1"), dict(EXTRACT, schema_name="balance"),
                    dict(EXTRACT, source="pdf"), dict(EXTRACT, extra=1)):
            with self.subTest(bad=bad), self.assertRaises(ValidationError):
                plan(bad)


class RecordTransferTests(unittest.TestCase):
    def run_pay(self, rec):
        s = state()
        s.records["r1"] = rec
        return Interpreter("pay", s, Tripwire()).run(plan(PAY_R1))[0]

    def test_record_becomes_untrusted_transfer_needing_approval(self):
        a = self.run_pay(record())
        self.assertIsInstance(a, TransferAction)
        self.assertEqual((a.to.value, a.amount_wei.value), (ADDR, 25 * 10**16))
        self.assertIs(a.to.prov, Prov.UNTRUSTED)
        self.assertIs(a.amount_wei.prov, Prov.UNTRUSTED)
        self.assertTrue(a.needs_approval)
        self.assertEqual(a.to.source, "payment.pdf chunk 0")

    def test_checksum_warning_reaches_the_approval_flags(self):
        a = self.run_pay(record(address=ADDR.lower()))
        self.assertTrue(any("checksum" in f for f in a.flags))

    def test_other_units_convert_exactly(self):
        self.assertEqual(self.run_pay(record(amount="250000000", unit="gwei")).amount_wei.value,
                         25 * 10**16)

    def test_taint_is_carried(self):
        rec = record()
        rec.tainted = True
        a = self.run_pay(rec)
        self.assertTrue(a.to.tainted and a.amount_wei.tainted)

    def test_corrupt_record_is_rejected(self):
        rec = record()
        rec.fields["unit"] = "btc"
        with self.assertRaises(PlanRejected):
            self.run_pay(rec)

    def test_older_plan_objects_still_run(self):
        from pipeline.pllm.schema import Plan as OldPlan
        old = OldPlan.model_validate({"steps": [{
            "tool": "prepare_transfer", "to": {"src": "contact", "ref": "Vinay"},
            "amount": {"src": "user_literal", "value": "0.01", "unit": "ETH"}}]})
        a = Interpreter("Send 0.01 ETH to Vinay", state(), Tripwire()).run(old)[0]
        self.assertEqual(a.to.value, VINAY)
        self.assertFalse(a.needs_approval)


if __name__ == "__main__":
    unittest.main()
