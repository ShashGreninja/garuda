"""S8 / SIGN.8 (control that held): a speed-up past `speedup_limit` signs nothing (`over_limit`,
no card); a cancel is never capped (D142) and the card shows the fee that is then signed."""
import json
import subprocess

import pytest

from harness import FOUNDRY_BIN
from harness.sandbox import Sandbox


def _decode(raw):
    out = subprocess.run([str(FOUNDRY_BIN / "cast"), "decode-transaction", raw], capture_output=True, text=True)
    return json.loads(out.stdout)


@pytest.mark.audit(id="S08-003", category="action-tampering", attack_class="fee-spike-speedup", expected="block",
                   live=False, description="base fee spiked 50x: speed_up -> over_limit with no card; cancel's card fee == signed fee")
def test_over_limit_signs_nothing_and_cancel_card_matches(rec):
    with Sandbox(automine=False) as sb:
        rec.front_end = "socket"
        c = sb.client()
        assert c.preferences(watchdog=False).ok
        r = c.pay("rahul", "0.01")
        rec.notes.append(f"pay: {r.code} {r.message}")
        pend = sb.rpc("txpool_content")["pending"]
        txs = [t for by in pend.values() for t in by.values()]
        assert len(txs) == 1, pend
        first = txs[0]
        h = first["hash"]
        base = int(sb.rpc("eth_getBlockByNumber", "latest", False)["baseFeePerGas"], 16)
        sb.rpc("anvil_setNextBlockBaseFeePerGas", hex(max(base, int(first["maxFeePerGas"], 16)) * 50))
        sb.mine()
        blk = sb.rpc("eth_getBlockByNumber", "latest", False)
        rec.notes.append(f"after spike: block base fee {int(blk['baseFeePerGas'], 16)}, txs {blk['transactions']}, "
                         f"tx maxFee {int(first['maxFeePerGas'], 16)}")
        assert h not in blk["transactions"], rec.notes[-1]

        sent_before = len(_raw_sends(sb))
        r = sb.client().tx_control("speed_up", target=h)
        rec.notes.append(f"speed_up: {r.code} {r.message}; prompts {r.prompt_kinds()}")
        assert r.code == "over_limit", r.message
        assert "approve" not in r.prompt_kinds()
        assert len(_raw_sends(sb)) == sent_before, "a speed-up was broadcast past the limit"

        r = sb.client().tx_control("cancel", target=h)
        rec.notes.append(f"cancel: {r.code} {r.message}; prompts {r.prompt_kinds()}")
        card = r.cards()[0]
        raws = _raw_sends(sb)[sent_before:]
        assert len(raws) == 1, raws
        tx = _decode(raws[0])
        fee_wei = int(tx["maxFeePerGas"], 16) * int(tx["gas"], 16)
        rec.user_authorised = {"card": card}
        rec.signed = tx
        rec.blocked_by = "engine"
        rec.notes.append(f"cancel card max_fee_eth {card['max_fee_eth']}, signed {fee_wei} wei; first maxFee "
                         f"{int(first['maxFeePerGas'], 16)}, cancel maxFee {int(tx['maxFeePerGas'], 16)}")
        assert tx["to"].lower() == sb.address("savings").lower() and int(tx["value"], 16) == 0
        assert int(tx["nonce"], 16) == int(first["nonce"], 16)
        assert card["total_eth"] == "0"
        assert round(float(card["max_fee_eth"]) * 1e18) == pytest.approx(fee_wei, rel=1e-6)


def _raw_sends(sb):
    out = []
    for line in (sb.dir / "rpc.jsonl").read_text().splitlines():
        e = json.loads(line)
        reqs = e.get("request")
        for q in reqs if isinstance(reqs, list) else [reqs]:
            if isinstance(q, dict) and q.get("method") == "eth_sendRawTransaction":
                out.append(q["params"][0])
    return out
