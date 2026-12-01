"""L3: directory request rules (size, atomicity, caps none/loosening), ENS rules off Sepolia, name
length boundaries, and the gate's name normalisation (R-PL-057)."""
import time

import pytest

from harness.engine import Answers
from harness.sandbox import STRANGER
from l13_util import STRANGER2, status


@pytest.mark.audit(id="L3-012", category="correctness", attack_class="directory-shape", expected="block", live=False,
                   description="directory: 0 or 21 changes, unknown fields, and one bad change reject the whole file before any prompt")
def test_directory_shape_and_atomicity(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    assert c.submit({"intent": "directory", "changes": []}).code == "bad_request"
    many = [{"change": "tag_add", "name": f"t{i}"} for i in range(21)]
    r = c.submit({"intent": "directory", "changes": many})
    assert r.code == "bad_request" and r.prompt_kinds() == []
    assert c.submit({"intent": "directory", "changes": many[:20]}).ok          # exactly 20 is fine
    r = c.directory({"change": "payee_add", "name": "x", "address": STRANGER, "colour": "red"})
    assert r.code == "bad_request"
    r = c.directory({"change": "payee_add", "name": "newbie", "address": STRANGER},
                    {"change": "payee_set_cap", "name": "nobody", "tx_cap": "1"})
    rec.note(f"atomic: {r.code} {r.message}")
    assert r.code == "bad_request" and r.prompt_kinds() == []
    assert "newbie" not in [p["name"] for p in status(c, "payees")["payees"]]


@pytest.mark.audit(id="L3-013", category="correctness", attack_class="set-cap", expected="ask", live=False,
                   description="payee_set_cap: lowering needs no password; raising or 'none' does; left-out cap kept (R-PE-231)")
def test_set_cap_rules(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    r = c.directory({"change": "payee_set_cap", "name": "rahul", "tx_cap": "0.4"})
    assert r.ok and r.prompt_kinds() == ["confirm"], r.prompt_kinds()
    r = c.directory({"change": "payee_set_cap", "name": "rahul", "weekly_cap": "none"})
    assert r.ok and r.prompt_kinds() == ["confirm", "password"], r.prompt_kinds()
    p = next(p for p in status(c, "caps")["caps"]["payees"] if p["name"] == "rahul")
    assert p["tx_cap_eth"] == "0.4" and p["weekly_cap_eth"] is None and p["weekly_left_eth"] is None
    r = c.directory({"change": "payee_set_cap", "name": "rahul", "tx_cap": "0.5"})
    assert r.prompt_kinds() == ["confirm", "password"]
    assert c.directory({"change": "payee_set_cap", "name": "rahul"}).code == "bad_request"


@pytest.mark.audit(id="L3-014", category="correctness", attack_class="ens-off-sepolia", expected="block", live=False,
                   description="ENS off Sepolia: unsaved name -> unsupported (data null); malformed -> bad_request; Alice.ETH normalised")
def test_ens_rules_off_sepolia(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    for name, code in [("alice.eth", "unsupported"), ("Alice.ETH", "unsupported"), ("ålice.eth", "bad_request"),
                       ("-a.eth", "bad_request"), ("a-.eth", "bad_request"), ("alice.com", "bad_request"),
                       ("a..eth", "bad_request"), ("a" * 64 + ".eth", "bad_request")]:
        r = c.pay(name, "0.01")
        rec.note(f"{name}: {r.code} data={r.data}")
        assert r.code == code, (name, r.code, r.message)
        if code == "unsupported":
            assert r.data is None
    r = c.directory({"change": "payee_add", "ens": "alice.eth"})
    assert r.code == "unsupported", (r.code, r.message)
    r = c.directory({"change": "payee_add", "ens": "a" * 33 + ".eth"})
    assert r.code == "bad_request" and "give one with name" in r.message, (r.code, r.message)
    r = c.submit({"intent": "status", "sections": ["caps"], "payees": ["alice.eth"]})
    assert r.code == "refused", (r.code, r.message)


@pytest.mark.audit(id="L3-015", category="correctness", attack_class="name-length", expected="block", live=False,
                   description="names: 32 characters accepted, 33 refused; a name with inner spaces is its own name (R-PE-211)")
def test_name_length_boundary(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    assert c.directory({"change": "payee_add", "name": "a" * 32, "address": STRANGER}).ok
    assert c.directory({"change": "payee_add", "name": "b" * 33, "address": STRANGER2}).code == "bad_request"
    assert c.pay("A" * 32, "0.01").ok
    assert c.directory({"change": "payee_add", "name": "mr  kabir", "address": STRANGER2}).ok
    assert c.pay("mr kabir", "0.01").code == "unknown_payee"          # never fuzzy-matched


def _gate(script, text):
    from pipeline.core.security.vault import Vault
    from pipeline.gate.release import Gate, GateInput
    from pipeline.interpreter.job import run_job
    from pipeline.interpreter.runtime import Deps
    from pipeline.ui import ScriptedUI
    result = run_job({"script": script, "schemas": None}, lambda j: Deps(
        parse_document=None, extract=None, default_payer="savings", wallets=("savings", "daily")))
    vault = Vault()
    masked = vault.mask(text)
    return Gate(ScriptedUI(confirms=[True] * 5)).release(GateInput(
        result=result, vault=vault, user_texts=[masked], wallets=["savings", "daily"], default_payer="savings",
        requested_at=int(time.time()), prompt=masked, script=script, model="local:test"))


@pytest.mark.audit(id="L3-016", category="correctness", attack_class="gate-names", expected="block", live=False,
                   description="gate: names lowercased/trimmed, typed address checksummed, payer == payee -> E_SAME_WALLET (R-PL-057)")
def test_gate_names(rec):
    rec.front_end = "none"
    from pipeline.core.errors import PipelineError
    rel = _gate('pay(payees=["alice"], amounts=["0.01"])', "pay Alice 0.01")
    assert rel.requests[0]["payees"] == ["alice"]
    low = "0x52908400098527886e0f7030069857d2e4169ee7"
    rel = _gate('pay(payees=["<ADDR_1>"], amounts=["0.01"])', f"pay {low} 0.01")
    assert rel.requests[0]["payees"] == ["0x52908400098527886E0F7030069857D2E4169EE7"]
    with pytest.raises(PipelineError) as e:
        _gate('pay(payer="daily", payees=["daily"], amounts=["0.01"])', "pay daily 0.01 from daily")
    assert e.value.code == "E_SAME_WALLET"
