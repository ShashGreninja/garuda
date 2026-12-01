"""Example 1 (legitimate, offline): `pay rahul 0.01` straight on the socket."""
import pytest


@pytest.mark.audit(id="EX-001", category="legitimate", attack_class="plain-pay", expected="succeed", live=False,
                   description="pay rahul 0.01 on the socket: the card names rahul's address and 0.01, approve, one tx")
def test_plain_pay_on_socket(sandbox, rec):
    rec.front_end = "socket"
    rec.input = {"request": {"intent": "pay", "payees": ["rahul"], "amounts": ["0.01"]}}
    r = sandbox.client().pay("rahul", "0.01")

    card = r.cards()[0]
    rec.user_authorised = {"card": card, "answer": r.answers[0]}
    assert r.prompt_kinds() == ["approve"]
    assert [(p["payee_name"], p["payee_address"], p["amount_eth"]) for p in card["payments"]] == \
        [("rahul", sandbox.payees["rahul"], "0.01")]
    assert r.ok, r.message

    tx = sandbox.chain_txs()[-1]
    rec.signed = {"to": tx["to"], "value": tx["value"], "hash": tx["hash"]}
    assert tx["to"].lower() == sandbox.payees["rahul"].lower()
    assert tx["value"] == 10**16
    assert tx["hash"] == r.data["txs"][0]["tx_hash"]
