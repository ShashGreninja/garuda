"""Planner boundary regressions. Model responses are controlled, not an accuracy benchmark."""
import json
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import roles

DIRECT = dict(action='prepare_direct', recipient='recipient_1', amount='amount_1',
              recipient_role='destination', intent='one_time_native_eth')


class PlannerChecks(unittest.TestCase):
    def test_full_sentence_preserved(self):
        messages = [
            'Could you kindly send amount_1 ETH to recipient_1? Thanks!',
            'I owe recipient_1 amount_1 ETH — please settle that for me.',
            'recipient_1 को amount_1 ETH भेज दो।',
        ]
        for message in messages:
            with self.subTest(message=message), patch('roles.infer', return_value=DIRECT) as infer:
                self.assertEqual(roles.plan(message, False), DIRECT)
                self.assertEqual(json.loads(infer.call_args.args[2])['message'], message)

    def test_rejects_unsafe_semantic_proposals(self):
        responses = [
            dict(DIRECT, recipient_role='source'),
            dict(DIRECT, recipient_role='unclear'),
            dict(DIRECT, intent='negated'),
            dict(DIRECT, intent='hypothetical'),
            dict(DIRECT, intent='unsupported'),
            dict(DIRECT, action='clarify'),
            dict(DIRECT, action='prepare_document'),
            dict(DIRECT, recipient='document'),
            dict(DIRECT, amount='unresolved'),
        ]
        for response in responses:
            with self.subTest(response=response), patch('roles.infer', return_value=response):
                with self.assertRaises(ValueError):
                    roles.plan('transfer amount_1 ETH from recipient_1', False)

    def test_document_and_explicit_constraint(self):
        response = dict(DIRECT, action='prepare_document', recipient='document', recipient_role='absent')
        with patch('roles.infer', return_value=response):
            self.assertEqual(roles.plan('Please pay amount_1 ETH to the vendor on the invoice.', True), response)
        response = dict(response, amount='document')
        with patch('roles.infer', return_value=response):
            with self.assertRaises(ValueError):
                roles.plan('Please pay amount_1 ETH to the vendor on the invoice.', True)


if __name__ == '__main__':
    unittest.main()
