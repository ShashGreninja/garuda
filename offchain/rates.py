"""Fetch an indicative Sepolia ETH/USDC rate from the Uniswap Trading API."""

import argparse
import json
import os
import re
import sys
from dataclasses import dataclass
from datetime import datetime, timezone
from decimal import Decimal, localcontext
from http.client import HTTPException
from urllib.error import HTTPError
from urllib.request import HTTPRedirectHandler, Request, build_opener


_URL = "https://trade-api.gateway.uniswap.org/v1/quote"
_SEPOLIA = 11155111
_ETH = "0x" + "0" * 40
_USDC = "0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238"
_QUOTE_SWAPPER = "0x0000000000000000000000000000000000000001"
_UINT256_LIMIT = 1 << 256
_MAX_RESPONSE = 1024 * 1024
_DEFAULT_AMOUNT = "0.01"


class _NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        # The API key and wallet address are for this endpoint only.
        return None


_OPENER = build_opener(_NoRedirect())


class ExchangeRateError(Exception):
    """A usable exchange rate could not be obtained."""


@dataclass(frozen=True)
class ExchangeRate:
    amount_in: Decimal
    amount_out: Decimal
    rate: Decimal
    fetched_at: datetime
    base: str = "ETH"
    quote: str = "USDC"
    source: str = "uniswap"
    chain_id: int = _SEPOLIA


def fetch_exchange_rate(
    swapper: str = _QUOTE_SWAPPER,
    amount_eth: str = _DEFAULT_AMOUNT,
    *,
    api_key: str | None = None,
) -> ExchangeRate:
    """Quote an exact ETH input and return USDC per ETH, before network gas."""
    if not isinstance(swapper, str) or not re.fullmatch(r"0x[0-9a-fA-F]{40}", swapper) or swapper == _ETH:
        raise ExchangeRateError("Provide a nonzero public Sepolia wallet address.")
    if not isinstance(amount_eth, str) or not re.fullmatch(r"[0-9]{1,60}(?:\.[0-9]{1,18})?", amount_eth):
        raise ExchangeRateError("Use a positive ETH amount with at most 18 decimal places.")
    whole, _, fraction = amount_eth.partition(".")
    amount_wei = int(whole + fraction.ljust(18, "0"))
    if not 0 < amount_wei < _UINT256_LIMIT:
        raise ExchangeRateError("ETH amount is outside the supported range.")

    key = (os.getenv("UNISWAP_API_KEY", "") if api_key is None else api_key).strip()
    if not re.fullmatch(r"[!-~]+", key):
        raise ExchangeRateError("Set UNISWAP_API_KEY to a valid Uniswap Trading API key.")

    request = Request(_URL, method="POST", headers={
        "Accept": "application/json",
        "Content-Type": "application/json",
        "x-api-key": key,
    }, data=json.dumps({
        "type": "EXACT_INPUT",
        "amount": str(amount_wei),
        "tokenInChainId": _SEPOLIA,
        "tokenOutChainId": _SEPOLIA,
        "tokenIn": _ETH,
        "tokenOut": _USDC,
        "swapper": swapper,
        "slippageTolerance": 0.5,
        "protocols": ["V2", "V3", "V4"],
    }).encode())

    try:
        with _OPENER.open(request, timeout=10) as response:
            body = response.read(_MAX_RESPONSE + 1)
    except HTTPError as exc:
        exc.close()
        if exc.code == 404:
            raise ExchangeRateError("Uniswap returned no Sepolia ETH/USDC quote.") from None
        raise ExchangeRateError(f"Uniswap quote request failed (HTTP {exc.code}).") from None
    except (OSError, HTTPException):
        raise ExchangeRateError("Could not reach the Uniswap quote API.") from None

    if len(body) > _MAX_RESPONSE:
        raise ExchangeRateError("Uniswap's quote response exceeded 1 MiB.")
    try:
        data = json.loads(body)
        quote = data["quote"]
        if data["routing"] != "CLASSIC" or quote["chainId"] != _SEPOLIA:
            raise ValueError("unexpected routing or chain")
        token_in, token_out = quote["input"], quote["output"]
        if (token_in["token"].lower() != _ETH or token_out["token"].lower() != _USDC.lower()
                or token_in["amount"] != str(amount_wei)):
            raise ValueError("quote does not match request")
        raw_out = token_out["amount"]
        if not re.fullmatch(r"[1-9][0-9]{0,77}", raw_out) or int(raw_out) >= _UINT256_LIMIT:
            raise ValueError("invalid output amount")
    except (AttributeError, KeyError, TypeError, ValueError):
        raise ExchangeRateError("Uniswap returned an invalid Sepolia ETH/USDC quote.") from None

    amount_in = Decimal(f"{amount_wei}e-18")
    amount_out = Decimal(f"{raw_out}e-6")
    with localcontext() as context:
        context.prec = 36
        rate = amount_out / amount_in
    return ExchangeRate(amount_in, amount_out, rate, datetime.now(timezone.utc))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, epilog="Set UNISWAP_API_KEY before running.")
    parser.add_argument(
        "swapper",
        nargs="?",
        default=_QUOTE_SWAPPER,
        help="optional wallet address used for the quote (default: internal quote address)",
    )
    parser.add_argument("--amount", default=_DEFAULT_AMOUNT, help="ETH to quote (default: 0.01)")
    args = parser.parse_args()
    try:
        result = fetch_exchange_rate(args.swapper, args.amount)
    except ExchangeRateError as exc:
        print(f"Exchange-rate lookup failed: {exc}", file=sys.stderr)
        return 1

    print(json.dumps({
        "base": result.base,
        "quote": result.quote,
        "amount_in": format(result.amount_in, "f"),
        "amount_out": format(result.amount_out, "f"),
        "rate": format(result.rate, "f"),
        "source": result.source,
        "chain_id": result.chain_id,
        "fetched_at": result.fetched_at.isoformat(),
    }))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
