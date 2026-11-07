"""Q-LLM tests that need no model: checksums, validation, parsing, merge rules."""
import unittest

from pydantic import ValidationError

from pipeline.qllm.eth_address import has_checksum_casing, keccak256, to_checksum_address
from pipeline.qllm.extract import (Candidate, ExtractionConflict, NothingFound, QLLMError,
                                   classify, extract_record, merge_candidates,
                                   parse_chunk_output)
from pipeline.qllm.schemas import SCHEMAS, PaymentRecord
from pipeline.qllm.validate import (ValidationFailure, payment_ambiguous, payment_grounded,
                                    validate_payment)

SPEC = SCHEMAS["payment"]
A = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"   # EIP-55 test vectors
B = "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359"


def rec(**kw):
    base = dict(address=A, amount="0.25", unit="ETH", name="Vinay")
    base.update(kw)
    return PaymentRecord(**base)


class AddressTests(unittest.TestCase):
    def test_keccak_known_vectors(self):
        self.assertEqual(keccak256(b"").hex(),
                         "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470")
        self.assertEqual(keccak256(b"abc").hex(),
                         "4e03657aea45a94fc7d47ba826c8d667c0d1e6e33a64a036ec44f58fa12d6c45")

    def test_eip55_vectors(self):
        for good in (A, B,
                     "0xdbF03B407c01E7cD3CBea99509d93f8DDDC8C6FB",
                     "0xD1220A0cf47c7B9Be7A2E6BA89F429762e7b9aDb"):
            self.assertEqual(to_checksum_address(good.lower()), good)

    def test_casing_detection(self):
        self.assertTrue(has_checksum_casing(A))
        self.assertFalse(has_checksum_casing(A.lower()))


class ValidateTests(unittest.TestCase):
    def test_good_payment(self):
        p = validate_payment(rec())
        self.assertEqual((p.address, p.amount, p.unit, p.amount_wei), (A, "0.25", "ETH", 25 * 10**16))
        self.assertEqual(p.notes, ())

    def test_lowercase_address_accepted_but_noted_and_normalised(self):
        p = validate_payment(rec(address=A.lower()))
        self.assertEqual(p.address, A)
        self.assertTrue(p.notes)

    def test_bad_checksum_rejected(self):
        bad = A[:-1] + ("D" if A[-1] != "D" else "d")
        with self.assertRaises(ValidationFailure):
            validate_payment(rec(address=bad))

    def test_homoglyph_and_malformed_addresses_rejected(self):
        for addr in (A.replace("a", "а", 1), A[:-1], "5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
                     " 0x" + "g" * 40, None, ""):
            with self.subTest(addr=addr), self.assertRaises(ValidationFailure):
                validate_payment(rec(address=addr))

    def test_bad_amounts_rejected(self):
        for amt in ("0", "0.0", "-1", "1e3", "1,000", "1.", ".5", "01", "abc", "", None, "٣"):
            with self.subTest(amt=amt), self.assertRaises(ValidationFailure):
                validate_payment(rec(amount=amt))

    def test_unit_and_sub_wei(self):
        with self.assertRaises(ValidationFailure):
            validate_payment(rec(unit=None))
        with self.assertRaises(ValidationFailure):
            validate_payment(rec(amount="0.5", unit="wei"))
        self.assertEqual(validate_payment(rec(amount="1", unit="gwei")).amount_wei, 10**9)

    def test_name_is_sanitised_display_text(self):
        p = validate_payment(rec(name="Vi​nay‮  Kumar\x00" + "x" * 100))
        self.assertTrue(p.name.startswith("Vinay Kumar"))
        self.assertLessEqual(len(p.name), 64)
        self.assertEqual(validate_payment(rec(name="​‌")).name, None)


class ParseAndMergeTests(unittest.TestCase):
    def test_parse_accepts_exact_shape_only(self):
        ok = parse_chunk_output('{"address":null,"amount":"1","unit":"ETH","name":null}', SPEC)
        self.assertEqual(ok.unit, "ETH")
        for bad in ('{"address":null,"amount":"1","unit":"BTC","name":null}',
                    '{"address":null,"extra":1}', "not json", "[]"):
            with self.subTest(bad=bad), self.assertRaises(ValidationError):
                parse_chunk_output(bad, SPEC)

    def test_classify(self):
        self.assertEqual(classify(PaymentRecord(), SPEC), "empty")
        self.assertEqual(classify(PaymentRecord(name="x"), SPEC), "incomplete")
        self.assertEqual(classify(PaymentRecord(address=A, amount="1"), SPEC), "incomplete")
        self.assertEqual(classify(rec(), SPEC), "complete")

    def test_merge_same_record_in_many_chunks_is_fine(self):
        c0 = Candidate(validate_payment(rec()), 0)
        c2 = Candidate(validate_payment(rec(address=A.lower(), amount="250000000", unit="gwei")), 2)
        self.assertEqual(merge_candidates([c0, c2], SPEC).chunk_index, 0)  # same address, same wei

    def test_merge_conflicts_and_nothing(self):
        c0 = Candidate(validate_payment(rec()), 0)
        c1 = Candidate(validate_payment(rec(address=B)), 1)
        c2 = Candidate(validate_payment(rec(amount="0.26")), 2)
        for other in (c1, c2):
            with self.assertRaises(ExtractionConflict):
                merge_candidates([c0, other], SPEC)
        with self.assertRaises(NothingFound):
            merge_candidates([], SPEC)


class TextCheckTests(unittest.TestCase):
    def test_ambiguous_when_two_different_addresses(self):
        self.assertTrue(payment_ambiguous(f"pay {A}\nor pay {B}"))
        self.assertFalse(payment_ambiguous(f"pay {A} and again {A.lower()}"))
        self.assertFalse(payment_ambiguous("no address here"))

    def test_grounding_requires_verbatim_values(self):
        p = validate_payment(rec())
        self.assertTrue(payment_grounded(p, f"Wallet {A.lower()} Amount 0.25 ETH"))
        self.assertFalse(payment_grounded(p, f"Wallet {A} Amount 0.30 ETH"))
        self.assertFalse(payment_grounded(p, f"Wallet {B} Amount 0.25 ETH"))


class GuardTests(unittest.TestCase):
    """extract_record's checks that fire before any model call (backend=None proves it)."""

    def test_unknown_schema(self):
        with self.assertRaises(QLLMError):
            extract_record(["x"], None, schema_name="nope")

    def test_empty_document(self):
        with self.assertRaises(NothingFound):
            extract_record(["", "   "], None)

    def test_too_many_or_too_big(self):
        with self.assertRaises(QLLMError):
            extract_record(["x"] * 51, None)
        with self.assertRaises(QLLMError):
            extract_record(["x" * 8001], None)

    def test_two_addresses_in_one_chunk_stops_without_asking_the_model(self):
        with self.assertRaises(ExtractionConflict):
            extract_record([f"Wallet {A}. Updated wallet {B}."], None)

    def test_to_record_hands_interpreter_an_untrusted_record(self):
        from pipeline.qllm.extract import Extraction
        e = Extraction("payment", validate_payment(rec()), "invoice.pdf", 3, tainted=True)
        r = e.to_record()
        self.assertEqual(r.fields["address"], A)
        self.assertEqual(r.source, "invoice.pdf chunk 3")
        self.assertTrue(r.tainted)


if __name__ == "__main__":
    unittest.main()
