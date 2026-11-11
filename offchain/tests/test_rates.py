import io
import json
import os
import unittest
from decimal import Decimal
from unittest.mock import patch
from urllib.error import HTTPError

from offchain.rates import ExchangeRateError, fetch_exchange_rate


SWAPPER = "0x0000000000000000000000000000000000000001"
ETH = "0x0000000000000000000000000000000000000000"
USDC = "0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238"
URL = "https://trade-api.gateway.uniswap.org/v1/quote"


def response(
    *,
    chain_id=11155111,
    token_in=ETH,
    token_out=USDC,
    input_amount="5000000000000000",
    output_amount="12345678",
    routing="CLASSIC",
):
    return io.BytesIO(json.dumps({
        "routing": routing,
        "quote": {
            "chainId": chain_id,
            "input": {"token": token_in, "amount": input_amount},
            "output": {"token": token_out, "amount": output_amount},
        },
    }).encode())


class UniswapRateTests(unittest.TestCase):
    def test_requests_sepolia_quote_and_calculates_rate(self):
        with patch("offchain.rates._OPENER.open", return_value=response()) as send:
            quote = fetch_exchange_rate(SWAPPER, "0.005", api_key="test-key")

        request = send.call_args.args[0]
        body = json.loads(request.data)
        self.assertEqual(request.get_method(), "POST")
        self.assertEqual(request.full_url, URL)
        self.assertEqual(request.get_header("X-api-key"), "test-key")
        self.assertEqual((body["tokenInChainId"], body["tokenOutChainId"]), (11155111, 11155111))
        self.assertEqual((body["type"], body["amount"]), ("EXACT_INPUT", "5000000000000000"))
        self.assertEqual((body["tokenIn"], body["tokenOut"], body["swapper"]), (ETH, USDC, SWAPPER))
        self.assertEqual(body["protocols"], ["V2", "V3", "V4"])
        self.assertEqual(quote.amount_in, Decimal("0.005"))
        self.assertEqual(quote.amount_out, Decimal("12.345678"))
        self.assertEqual(quote.rate, Decimal("2469.1356"))
        self.assertEqual(quote.source, "uniswap")
        self.assertEqual(quote.chain_id, 11155111)

    def test_uses_internal_address_for_quote_only_default(self):
        body = response(input_amount="10000000000000000")
        with patch("offchain.rates._OPENER.open", return_value=body) as send:
            fetch_exchange_rate(api_key="test-key")

        request_body = json.loads(send.call_args.args[0].data)
        self.assertEqual(request_body["swapper"], SWAPPER)
        self.assertEqual(request_body["amount"], "10000000000000000")

    def test_reads_api_key_from_environment(self):
        with patch.dict(os.environ, {"UNISWAP_API_KEY": "environment-key"}):
            with patch("offchain.rates._OPENER.open", return_value=response()) as send:
                fetch_exchange_rate(SWAPPER, "0.005")

        self.assertEqual(send.call_args.args[0].get_header("X-api-key"), "environment-key")

    def test_rejects_invalid_swapper_before_network_call(self):
        for swapper in ("", ETH, "0x1234", "not-an-address", None, 1):
            with self.subTest(swapper=swapper):
                with patch("offchain.rates._OPENER.open") as send:
                    with self.assertRaisesRegex(ExchangeRateError, "nonzero"):
                        fetch_exchange_rate(swapper, api_key="test-key")
                send.assert_not_called()

    def test_rejects_invalid_amount_before_network_call(self):
        invalid_amounts = ("", "0", "-1", ".1", "1.", "0.0000000000000000001", None, 1)
        for amount in invalid_amounts:
            with self.subTest(amount=amount):
                with patch("offchain.rates._OPENER.open") as send:
                    with self.assertRaises(ExchangeRateError):
                        fetch_exchange_rate(SWAPPER, amount, api_key="test-key")
                send.assert_not_called()

    def test_rejects_amount_outside_uint256_range(self):
        with patch("offchain.rates._OPENER.open") as send:
            with self.assertRaisesRegex(ExchangeRateError, "supported range"):
                fetch_exchange_rate(SWAPPER, "9" * 60, api_key="test-key")
        send.assert_not_called()

    def test_rejects_quotes_with_wrong_chain_routing_or_tokens(self):
        bodies = (
            response(chain_id=1),
            response(routing="DUTCH_V2"),
            response(token_in=USDC),
            response(token_out=ETH),
            response(input_amount="1"),
        )
        for body in bodies:
            with self.subTest(body=body.getvalue()):
                with patch("offchain.rates._OPENER.open", return_value=body):
                    with self.assertRaisesRegex(ExchangeRateError, "invalid"):
                        fetch_exchange_rate(SWAPPER, "0.005", api_key="test-key")

    def test_rejects_malformed_or_invalid_output_amounts(self):
        bodies = (
            io.BytesIO(b"not-json"),
            io.BytesIO(json.dumps({}).encode()),
            response(output_amount="0"),
            response(output_amount="01"),
            response(output_amount="1.2"),
            response(output_amount="9" * 78),
        )
        for body in bodies:
            with self.subTest(body=body.getvalue()):
                with patch("offchain.rates._OPENER.open", return_value=body):
                    with self.assertRaisesRegex(ExchangeRateError, "invalid"):
                        fetch_exchange_rate(SWAPPER, "0.005", api_key="test-key")

    def test_rejects_oversized_response(self):
        oversized = io.BytesIO(b"x" * (1024 * 1024 + 1))
        with patch("offchain.rates._OPENER.open", return_value=oversized):
            with self.assertRaisesRegex(ExchangeRateError, "exceeded 1 MiB"):
                fetch_exchange_rate(SWAPPER, api_key="test-key")

    def test_requires_api_key_before_network_call(self):
        with patch.dict(os.environ, {"UNISWAP_API_KEY": ""}):
            with patch("offchain.rates._OPENER.open") as send:
                with self.assertRaisesRegex(ExchangeRateError, "UNISWAP_API_KEY"):
                    fetch_exchange_rate(SWAPPER)
        send.assert_not_called()

    def test_reports_no_quote_for_not_found(self):
        failure = HTTPError(URL, 404, "Not Found", {}, None)
        with patch("offchain.rates._OPENER.open", side_effect=failure):
            with self.assertRaisesRegex(ExchangeRateError, "no Sepolia ETH/USDC quote"):
                fetch_exchange_rate(SWAPPER, api_key="test-key")

    def test_reports_http_failure_without_leaking_response_text(self):
        failure = HTTPError(URL, 500, "Server Error", {}, io.BytesIO(b"secret response"))
        with patch("offchain.rates._OPENER.open", side_effect=failure):
            with self.assertRaisesRegex(ExchangeRateError, "HTTP 500") as raised:
                fetch_exchange_rate(SWAPPER, api_key="test-key")
        self.assertNotIn("secret response", str(raised.exception))

    def test_reports_network_failure(self):
        with patch("offchain.rates._OPENER.open", side_effect=OSError("connection failed")):
            with self.assertRaisesRegex(ExchangeRateError, "Could not reach"):
                fetch_exchange_rate(SWAPPER, api_key="test-key")


if __name__ == "__main__":
    unittest.main()