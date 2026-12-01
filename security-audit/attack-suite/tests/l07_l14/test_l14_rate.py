"""L14: `rate` (PO §3 rate, D143, R-RT rows) against the harness Quoter (a Sepolia-shaped anvil
with a stub QuoterV2; never real Sepolia)."""
import time

import pytest

from harness.sandbox import Sandbox


def quoter_calls(sb):
    p = sb.dir / "rpc.quoter.jsonl"
    return len(p.read_text().splitlines()) if p.exists() else 0


@pytest.mark.audit(live=False, id="L14-001", category="correctness", attack_class="rate-quote", expected="succeed",
                   description="defaults 0.01 ETH / 10 USDC, exact effective rate both ways, decimals refused not "
                               "rounded, 15 s cache, refusals with the documented codes, answered with reads off")
def test_rate_rules(rec):
    rec.front_end = "socket"
    with Sandbox(rate=True, seed="empty") as sb:
        c = sb.client()
        rate = lambda **kw: c.submit({"intent": "rate", **kw})
        off = rate(base="ETH", quote="USDC")
        assert off.code == "unsupported" and "only available on sepolia" in off.message
        assert c.network("use", "sepolia", rpc="sbx").ok
        n0 = quoter_calls(sb)
        r = rate(base="ETH", quote="USDC")
        assert r.ok, (r.code, r.message)
        d = r.data
        assert (d["base"], d["quote"], d["amount_in"], d["amount_out"], d["effective_rate"], d["route"],
                d["source"], d["chain_id"]) == ("ETH", "USDC", "0.01", "30", "3000", "direct", "uniswap-v3-quoter", 11155111)
        assert d["fetched_at"].endswith("Z") and d["fee_tier"] in (100, 500, 3000, 10000)
        n1 = quoter_calls(sb)
        sb.quoter.set(amount_out=31_000_000)
        again = rate(base="eth", quote="usdc", amount="0.01")
        assert again.data == d and quoter_calls(sb) == n1, "a read within 15 s was not served from the cache"
        u = rate(base="USDC", quote="ETH")                      # 10 USDC -> 31e6 wei
        assert (u.data["amount_in"], u.data["amount_out"], u.data["effective_rate"]) == ("10", "0.000000000031", "0.0000000000031")
        odd = rate(base="USDC", quote="ETH", amount="1.123456")
        assert odd.data["effective_rate"] == "0.000000000027593425", odd.data   # 31e12 / 1123456, truncated
        assert rate(base="USDC", quote="ETH", amount="1.1234567").code == "bad_request"
        assert rate(base="ETH", quote="USDC", amount="0").code == "bad_request"
        assert rate(base="ETH", quote="ETH").code == "bad_request"
        assert rate(base="ETH", quote="USDT").code == "unsupported"
        assert rate(base="ETH", quote="DAI").code == "unsupported"
        assert c.settings("deny_reads").ok
        assert rate(base="ETH", quote="USDC", amount="0.02").ok, "rate refused with reads off"
        time.sleep(16)
        fresh = rate(base="ETH", quote="USDC")
        assert fresh.data["amount_out"] == "31" and fresh.data["effective_rate"] == "3100", "cache older than 15 s served"
        sb.quoter.set(liquidity=0)
        assert rate(base="ETH", quote="USDC", amount="0.03").code == "refused"
        sb.quoter.set(liquidity=10**18)
        sb.quoter.revert_quotes()
        assert rate(base="ETH", quote="USDC", amount="0.04").code == "refused"
        rec.timings = {"quoter_calls_first_quote": n1 - n0}
