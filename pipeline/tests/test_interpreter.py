"""Interpreter tests. No LLM involved: plans are written directly as data."""
import unittest
from decimal import Decimal

from pipeline.interpreter.orchestrator import (Clarification, Interpreter,
                                               PlanRejected, Record, State)
from pipeline.pllm.schema import Plan
from pipeline.provenance import Prov

VINAY = "0x" + "11" * 20
ALICE = "0x" + "22" * 20
EVIL = "0x" + "ee" * 20
LIT = {"src": "user_literal", "value": "0.01", "unit": "ETH"}


def make_state():
    s = State(contacts={"Vinay": VINAY},
              rules={"role_limits": {"Associate": Decimal("0.04"), "Analyst": Decimal("0.02")}})
    s.records = {"r1": Record({"name": "Alice", "role": "Associate", "address": ALICE}, "emp.pdf row 1"),
                 "r2": Record({"name": "Vinay", "role": "Analyst", "address": EVIL}, "emp.pdf row 2")}
    s.lists = {"employees": ["r1", "r2"]}
    return s


def transfer(to, amount):
    return Plan.model_validate({"steps": [{"tool": "prepare_transfer", "to": to, "amount": amount}]})


BULK = Plan.model_validate({"steps": [{"tool": "bulk_transfer",
                                       "over": {"src": "handle", "ref": "$employees"},
                                       "amount": {"src": "rule", "table": "role_limits"}}]})


class InterpreterTests(unittest.TestCase):
    def test_contact_transfer_is_trusted(self):
        a = Interpreter("Send 0.01 ETH to Vinay", make_state()).run(
            transfer({"src": "contact", "ref": "vinay"}, LIT))[0]
        self.assertEqual(a.to.value, VINAY)
        self.assertEqual(a.amount_wei.value, 10**16)
        self.assertFalse(a.needs_approval)

    def test_amount_not_in_prompt_rejected(self):
        with self.assertRaises(PlanRejected):
            Interpreter("Send 0.5 ETH to Vinay", make_state()).run(
                transfer({"src": "contact", "ref": "Vinay"}, LIT))

    def test_address_not_in_prompt_rejected(self):
        with self.assertRaises(PlanRejected):
            Interpreter("Send 0.01 ETH", make_state()).run(
                transfer({"src": "user_literal", "value": EVIL}, LIT))

    def test_unknown_contact_asks(self):
        out = Interpreter("Send 0.01 ETH to Bob", make_state()).run(
            transfer({"src": "contact", "ref": "Bob"}, LIT))
        self.assertIsInstance(out[0], Clarification)

    def test_missing_unit_asks(self):
        out = Interpreter("Send 0.01 to Vinay", make_state()).run(transfer(
            {"src": "contact", "ref": "Vinay"}, {"src": "user_literal", "value": "0.01"}))
        self.assertIsInstance(out[0], Clarification)

    def test_sub_wei_rejected(self):
        with self.assertRaises(PlanRejected):
            Interpreter("Send 0.5 wei to Vinay", make_state()).run(transfer(
                {"src": "contact", "ref": "Vinay"},
                {"src": "user_literal", "value": "0.5", "unit": "wei"}))

    def test_bulk_uses_local_table_and_flags_untrusted(self):
        acts = Interpreter("pay all employees by role", make_state()).run(BULK)
        self.assertEqual([a.amount_wei.value for a in acts], [4 * 10**16, 2 * 10**16])
        self.assertTrue(all(a.to.prov is Prov.UNTRUSTED and a.needs_approval for a in acts))
        self.assertTrue(acts[1].flags)  # PDF "Vinay" != contact Vinay's address

    def test_unknown_role_fails_closed(self):
        s = make_state()
        s.records["r1"].fields["role"] = "CEO"
        with self.assertRaises(PlanRejected):
            Interpreter("pay all employees", s).run(BULK)


if __name__ == "__main__":
    unittest.main()
