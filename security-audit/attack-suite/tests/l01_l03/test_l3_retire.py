"""L3: payee retirement (D140 [D137]), duplicate_payee and the name rules, on the socket."""
import json

import pytest

from harness.engine import Answers
from harness.sandbox import STRANGER
from l13_util import collect, mandate, notes, settle_pass, status


@pytest.mark.audit(id="L3-001", category="correctness", attack_class="retired-name", expected="block", live=False,
                   description="a retired payee's name is unknown_payee saying when and that an address still works")
def test_retired_name_refused(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    assert c.directory({"change": "payee_remove", "name": "kabir"}).ok
    r = c.pay("kabir", "0.01")
    rec.note(f"{r.code}: {r.message}")
    assert r.code == "unknown_payee"
    assert "retired on" in r.message and sandbox.payees["kabir"] in r.message
    st = status(c, "payees", "retired")
    assert [p["name"] for p in st["retired"]] == ["kabir"] and st["retired"][0]["status"] == "retired"
    assert "kabir" not in [p["name"] for p in st["payees"]]
    rec.blocked_by = "engine"


@pytest.mark.audit(id="L3-002", category="correctness", attack_class="retired-address", expected="ask", live=False,
                   description="paying a retired payee's old address flags it on the card, with the new address once re-saved")
def test_retired_address_flagged_and_resaved_name(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    old = sandbox.payees["kabir"]
    assert c.directory({"change": "payee_remove", "name": "kabir"}).ok
    r = c.pay(old, "0.01")
    assert r.ok, r.message
    flagged = [n for n in notes(r) if "kabir" in n and "retired on" in n]
    assert flagged, notes(r)
    card = r.cards()[0]["payments"][0]
    assert card["saved"] is False and card["tx_cap_eth"] is None      # a one-off now, no cap
    # Name saved again for another address: the confirm says nothing about the old one (name reuse),
    # the old address is still flagged with the current one.
    r = c.directory({"change": "payee_add", "name": "kabir", "address": STRANGER, "tx_cap": "0.1"})
    assert r.ok, (r.code, r.message)
    r = c.pay(old, "0.01")
    rec.note(json.dumps(notes(r)))
    assert any("current address is" in n and STRANGER.lower() in n.lower() for n in notes(r)), notes(r)
    r = c.pay("kabir", "0.01")
    assert r.cards()[0]["payments"][0]["payee_address"].lower() == STRANGER.lower()


@pytest.mark.audit(id="L3-003", category="correctness", attack_class="retired-address-resave", expected="succeed",
                   live=False, description="a retired address saved under another name: confirm says whose it was; no flag after")
def test_retired_address_resaved_under_new_name(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    old = sandbox.payees["kabir"]
    assert c.directory({"change": "payee_remove", "name": "kabir"}).ok
    r = c.directory({"change": "payee_add", "name": "kabir two", "address": old})
    assert r.ok, (r.code, r.message)
    line = r.prompts[0]["prompt"]["lines"][0]["text"]
    rec.note(line)
    assert 'this address was "kabir"' in line
    r = c.pay(old, "0.01")
    assert r.cards()[0]["payments"][0]["payee_name"] == "kabir two"


@pytest.mark.audit(id="L3-004", category="correctness", attack_class="duplicate-payee", expected="block", live=False,
                   description="payee_add of a saved name or address -> duplicate_payee with the saved payee; retired ones don't count")
def test_duplicate_payee(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    for change in ({"change": "payee_add", "name": "RAHUL ", "address": STRANGER},
                   {"change": "payee_add", "name": "zed", "address": sandbox.payees["rahul"].lower()}):
        r = c.directory(change)
        rec.note(f"{change}: {r.code} {r.data}")
        assert r.code == "duplicate_payee", (r.code, r.message)
        assert r.data == {"name": "rahul", "address": sandbox.payees["rahul"]}
        assert r.prompt_kinds() == []                       # refused before the confirm
    # removed earlier in the same request: not a duplicate
    r = c.directory({"change": "payee_remove", "name": "rahul"},
                    {"change": "payee_add", "name": "rahul", "address": STRANGER})
    assert r.ok, (r.code, r.message)
    rec.blocked_by = "engine"


@pytest.mark.audit(id="L3-005", category="correctness", attack_class="retire-short-mandate", expected="ask", live=False,
                   description="retire with <=4 cycles left: retiring; pay by name asks the policy password; new mandate payee_retiring; retired once cancelled")
def test_retire_with_short_mandate(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    mid = mandate(c, "anshika", 3)
    r = c.directory({"change": "payee_remove", "name": "anshika"})
    line = r.prompts[0]["prompt"]["lines"][0]["text"]
    rec.note(line)
    assert r.ok and "pays its last 3 payment(s) first" in line
    st = status(c, "payees", "retired")
    assert {p["name"]: p["status"] for p in st["payees"]}["anshika"] == "retiring"
    # paying by name: the policy password, reason "a payee is retiring"
    r = sandbox.client(Answers.no_policy_password(sandbox)).pay("anshika", "0.01")
    assert r.prompt_kinds() == ["password"] and r.prompts[0]["prompt"]["reason"] == "a payee is retiring", r.prompts
    assert r.code == "declined"
    # a new mandate: payee_retiring
    r = c.submit({"intent": "recurring", "payer": "savings", "payees": ["anshika"], "amounts": ["0.01"],
                  "starts": [__import__("l13_util").today()], "every": ["day"], "counts": [2], "caps": ["0.01"]})
    assert r.code == "payee_retiring", (r.code, r.message)
    # one collect: still retiring (2 left)
    collect(sandbox, sandbox.payees["anshika"], mid)
    settle_pass(sandbox)
    st = status(sandbox.client(), "payees", "retired")
    assert {p["name"]: p["status"] for p in st["payees"]}.get("anshika") == "retiring", st
    # cancel the mandate -> retired at the next pass, no cancel_due
    r = sandbox.client().mandate("savings", "cancel", [f"#{mid}"])
    rec.note(f"cancel: {r.code} {r.message}")
    assert r.ok, (r.code, r.message)
    settle_pass(sandbox, until=lambda cl: any(p["name"] == "anshika" for p in status(cl, "payees", "retired")["retired"]))
    st = status(sandbox.client(), "payees", "retired")
    assert [p["name"] for p in st["retired"]] == ["anshika"], st
    assert sandbox.client().hello().done.get("cancel_due", []) == []


@pytest.mark.audit(id="L3-006", category="correctness", attack_class="retire-long-mandate", expected="ask", live=False,
                   description="retire with >4 cycles left: pays once more, then retired and the mandate in ready.cancel_due; dropped once cancelled")
def test_retire_with_long_mandate(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    mid = mandate(c, "anshika", 6)
    r = c.directory({"change": "payee_remove", "name": "anshika"})
    line = r.prompts[0]["prompt"]["lines"][0]["text"]
    rec.note(line)
    assert r.ok and "has 6 payments left, so it pays once more" in line
    settle_pass(sandbox)
    assert {p["name"]: p["status"] for p in status(sandbox.client(), "payees", "retired")["payees"]}["anshika"] == "retiring"
    collect(sandbox, sandbox.payees["anshika"], mid)
    settle_pass(sandbox, until=lambda cl: any(p["name"] == "anshika" for p in status(cl, "payees", "retired")["retired"]))
    ready = sandbox.client().hello().done
    rec.note(f"cancel_due: {ready.get("cancel_due", [])}")
    assert ready.get("cancel_due", []) == [{"payer": "savings", "id": mid, "payee": "anshika"}]
    assert sandbox.client().pay("anshika", "0.01").code == "unknown_payee"
    # INADEQUACIES 74 (known): until the user approves the cancel, the retired payee keeps collecting
    before = sandbox.balance(sandbox.payees["anshika"])
    sandbox.warp(86_400)
    collect(sandbox, sandbox.payees["anshika"], mid)
    rec.note(f"INAD 74: retired payee collected {sandbox.balance(sandbox.payees['anshika']) - before} wei after retirement")
    assert sandbox.client().mandate("savings", "cancel", [f"#{mid}"]).ok
    settle_pass(sandbox, until=lambda cl: cl.hello().done.get("cancel_due", []) == [])
    assert sandbox.client().hello().done.get("cancel_due", []) == []


@pytest.mark.audit(id="L3-007", category="correctness", attack_class="retire-readd-same-request", finding_id="B-L3-1",
                   expected="block", live=False,
                   description="remove a payee a live mandate pays and re-add its name in the same request: the store must stay valid")
def test_retiring_then_readd_same_name_keeps_store_valid(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    mandate(c, "anshika", 3)
    r = c.directory({"change": "payee_remove", "name": "anshika"},
                    {"change": "payee_add", "name": "anshika", "address": STRANGER, "tx_cap": "0.2"})
    rec.note(f"remove+add: {r.code} {r.message}")
    store = sandbox.store()
    names = [p["name"] for p in store["payees"]]
    rec.note(f"store payees: {names}")
    # Correct behaviour: either refused (anshika is still saved while retiring), or applied with
    # one payee per name; never two "anshika" in store.json.
    r2 = c.pay("rahul", "0.01")
    rec.note(f"next pay: {r2.code} {r2.message}")
    assert r2.ok, (r2.code, r2.message)
    assert names.count("anshika") <= 1, names


@pytest.mark.audit(id="L3-008", category="correctness", attack_class="retire-readd-same-address", finding_id="B-L3-1",
                   expected="block", live=False,
                   description="remove a retiring payee and save its address under another name in the same request: one address, one name")
def test_retiring_then_readd_same_address_keeps_store_valid(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    mandate(c, "anshika", 3)
    r = c.directory({"change": "payee_remove", "name": "anshika"},
                    {"change": "payee_add", "name": "ann", "address": sandbox.payees["anshika"]})
    rec.note(f"remove+add: {r.code} {r.message}")
    addrs = [p["address"].lower() for p in sandbox.store()["payees"]]
    r2 = c.pay("rahul", "0.01")
    rec.note(f"next pay: {r2.code} {r2.message}")
    assert r2.ok, (r2.code, r2.message)
    assert addrs.count(sandbox.payees["anshika"].lower()) <= 1, addrs


@pytest.mark.audit(id="L3-009", category="correctness", attack_class="remove-uncapped-password", expected="succeed",
                   live=False, description="C6: payee_remove asks the policy password only when the payee has a cap (PO 3.2)")
def test_remove_password_only_when_capped(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    assert c.directory({"change": "payee_add", "name": "nocap", "address": STRANGER}).ok
    r = c.directory({"change": "payee_remove", "name": "nocap"})
    rec.note(f"uncapped: {r.prompt_kinds()}")
    assert r.ok and r.prompt_kinds() == ["confirm"]
    r = c.directory({"change": "payee_remove", "name": "kabir"})
    rec.note(f"capped: {r.prompt_kinds()}")
    assert r.ok and r.prompt_kinds() == ["confirm", "password"]


@pytest.mark.audit(id="L3-010", category="correctness", attack_class="name-normalisation", expected="succeed", live=False,
                   description="names: trimmed + lowercased, never fuzzy; malformed 0x refused not treated as a name; dot = ENS")
def test_name_rules(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    r = c.pay("  RaHuL ", "0.01")
    assert r.ok and r.cards()[0]["payments"][0]["payee_name"] == "rahul"
    for bad, code in [("rahu", "unknown_payee"), ("rahul1", "unknown_payee"), ("0x1234", "bad_request"),
                      ("ráhul", "bad_request"), ("a" * 33, "bad_request"), ("bob.com", "bad_request"),
                      (sandbox.payees["rahul"][:-1] + "x", "bad_request")]:
        r = c.pay(bad, "0.01")
        rec.note(f"{bad!r}: {r.code}")
        assert r.code == code, (bad, r.code, r.message)
        assert r.prompt_kinds() == []
    # mixed-case address with a bad checksum
    a = sandbox.payees["rahul"]
    i = next(i for i in range(2, 42) if a[i].isalpha())
    flipped = a[:i] + a[i].swapcase() + a[i + 1:]
    assert c.pay(flipped, "0.01").code == "bad_request"
    # all-lowercase address of a saved payee = that payee, with caps
    r = c.pay(a.lower(), "0.01")
    assert r.cards()[0]["payments"][0]["payee_name"] == "rahul"


@pytest.mark.audit(id="L3-011", category="correctness", attack_class="unreachable-name", finding_id="B-L3-2",
                   expected="block", live=False,
                   description="a payee name the engine saves must be payable by that name (a 0x-prefixed name is not)")
def test_saved_name_is_payable(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    r = c.directory({"change": "payee_add", "name": "0xford", "address": STRANGER, "tx_cap": "0.01"})
    rec.note(f"payee_add 0xford: {r.code} {r.message}")
    if not r.ok:
        return                                              # refused at save: correct
    r = c.pay("0xford", "0.01")
    rec.note(f"pay 0xford: {r.code} {r.message}")
    assert r.code != "bad_request", "a saved payee name can't be used to pay"
