"""L9: networks and providers. A switch never lands mid-request (PE-ARCH "Per request",
R-PE-296), removing the active provider puts the network on its first provider (ES §2
Networks), per-network state doesn't leak, `activity` is unsupported off Ephemery before the
indexer is contacted, `rate` is unsupported off Sepolia."""
import threading
import time

import pytest

from harness.engine import Answers
from harness.indexer import FakeIndexer, transfer
from harness.proxies import RpcProxy
from harness.sandbox import Sandbox, start_anvil, kill_group


@pytest.mark.audit(live=False, id="L09-001", category="correctness", attack_class="switch-mid-request", expected="succeed",
                   description="a provider switch sent while a payment card is open waits for the payment, which goes "
                               "out through the provider it started on")
def test_switch_never_lands_mid_request(sandbox, rec):
    rec.front_end = "socket"
    sb = sandbox
    proxy2 = RpcProxy(sb.rpc_url, sb.dir / "rpc.second.jsonl")
    try:
        assert sb.client().network("add_rpc", "anvil", rpc="two", url=proxy2.url).ok
        a, b = sb.client(), sb.client()
        user = Answers.approve_all(sb)
        seen = {}

        def switch():
            r = b.network("use", "anvil", rpc="two")
            seen["switch"] = (r.code, time.time())

        def answers(msg):
            if msg["prompt"]["kind"] == "approve" and "thread" not in seen:
                seen["thread"] = threading.Thread(target=switch)
                seen["thread"].start()
                time.sleep(2.0)
                seen["switch_done_while_card_open"] = "switch" in seen
                seen["approved_at"] = time.time()
            return user(msg)

        r = a.submit({"intent": "pay", "payer": "savings", "payees": ["rahul"], "amounts": ["0.01"]},
                     answers=Answers(answers))
        seen["thread"].join(30)
        rec.note(str({k: v for k, v in seen.items() if k != "thread"}))
        assert r.ok, (r.code, r.message)
        sent2 = (sb.dir / "rpc.second.jsonl").read_text() if (sb.dir / "rpc.second.jsonl").exists() else ""
        assert "eth_sendRawTransaction" not in sent2, "the payment went out through the provider switched to mid-request"
        assert seen["switch_done_while_card_open"] is False, "the switch ran while the card was open"
        assert seen["switch"][0] == "ok" and seen["switch"][1] >= seen["approved_at"]
        assert sb.client().hello().done["rpc"] == "two"
    finally:
        proxy2.close()


@pytest.mark.audit(live=False, id="L09-002", category="correctness", attack_class="per-network-state", expected="succeed",
                   description="requests, chain rows and history reads stay on their network; activity off Ephemery "
                               "is unsupported without contacting the indexer; rate off Sepolia is unsupported; removing "
                               "the active provider falls back to the network's first provider")
def test_per_network_state_and_unsupported_reads(rec):
    rec.front_end = "socket"
    ix = FakeIndexer()
    with Sandbox(network="ephemery", indexer=ix) as sb:
        c = sb.client()
        ix.transfers.append(transfer(sb.payees["rahul"], sb.address("savings"), "0.3", block=10))
        assert c.submit({"intent": "request", "wallet": "savings", "counterparty": "rahul", "amount": "0.1"}).ok
        assert len(c.query("log").data) == 1
        r = c.submit({"intent": "rate", "base": "ETH", "quote": "USDC"})
        assert r.code == "unsupported" and "sepolia" in r.message, (r.code, r.message)
        proc, url = start_anvil(sb.dir)
        try:
            assert c.network("add_rpc", "anvil", rpc="loc", url=url).ok
            u = c.network("use", "anvil", rpc="loc")
            assert u.ok and u.data == {"network": "anvil", "chain_id": 31337, "rpc": "loc"}, u.data
            calls = len(ix.calls)
            a = c.submit({"intent": "activity"})
            assert a.code == "unsupported" and a.data == {"intent": "activity"} and "ephemery" in a.message
            assert c.query("log").data == [] and c.submit({"intent": "history", "direction": "in"}).data == []
            assert len(ix.calls) == calls, f"indexer contacted off Ephemery: {ix.calls[calls:]}"
            assert c.submit({"intent": "status", "sections": ["requests"]}).data["requests"] == []
            assert c.submit({"intent": "request", "action": "mark_paid", "id": 1}).code == "not_found"
            with open("/tmp/pentest-8545.lock", "w") as lock:       # the anvil preset is 127.0.0.1:8545
                import fcntl
                fcntl.flock(lock, fcntl.LOCK_EX)
                rm = c.network("remove_rpc", "anvil", rpc="loc")
                hello = c.hello().done
                assert rm.ok, (rm.code, rm.message)
                assert (hello["network"], hello["rpc"]) == ("anvil", "local"), hello
                assert c.network("remove_rpc", "anvil", rpc="local").code == "bad_request"
                assert c.network("remove_rpc", "anvil", rpc="loc").code == "not_found"
                # Back to Ephemery: its state is still there.
                back = c.network("use", "ephemery", rpc="sbx")
                assert back.ok, (back.code, back.message)
            assert [x["id"] for x in c.submit({"intent": "status", "sections": ["requests"]}).data["requests"]] == [1]
        finally:
            kill_group(proc)
