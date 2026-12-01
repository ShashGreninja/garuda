"""L1: amounts and units on the socket (exact card and chain values, batch totals, refusals),
the Rust property tests (parsing, wallet display, exact totals, cap rounding) and the release
gate's typed-amount grounding (R-PL-053)."""
import time
from decimal import Decimal

import pytest

from harness import run_cargo_test
import l13_util  # noqa: F401  (L13_PE_BIN re-test hook)


@pytest.mark.audit(id="L1-001", category="correctness", attack_class="amount-exact", expected="succeed", live=False,
                   description="1 wei and an 18-decimal amount reach the card and the chain exactly; a batch total is exact")
def test_exact_amounts_card_and_chain(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    r = c.pay("rahul", "0.000000000000000001")
    assert r.ok, r.message
    assert r.cards()[0]["payments"][0]["amount_eth"] == "0.000000000000000001"
    assert sandbox.chain_txs()[-1]["value"] == 1
    r = c.pay("anshika", " 0.123456789012345678 ")
    assert r.ok and r.cards()[0]["payments"][0]["amount_eth"] == "0.123456789012345678"
    assert sandbox.chain_txs()[-1]["value"] == 123456789012345678
    r = c.pay(["parth", "kabir"], ["0.01", "0.02"])          # 0.1 + 0.2 style: exact, no float
    card = r.cards()[0]
    assert r.ok and card["total_eth"] == "0.03", (r.code, card.get("total_eth"))
    assert r.data["txs"] and all(t.get("tx_hash") for t in r.data["txs"])
    got = {t["to"].lower(): t["value"] for t in sandbox.chain_txs()[-2:]}
    rec.note(f"batch txs: {got}")


@pytest.mark.audit(id="L1-002", category="correctness", attack_class="amount-refusals", expected="block", live=False,
                   description="amounts: JSON numbers, exponents, signs, commas, 19 decimals, zero refused as bad_request before any prompt")
def test_amount_refusals(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    bad = [0.01, "1e-3", "-0.01", "+0.01", "1,5", "0.0000000000000000001", "0", "0.0", "", " ", "0x10", "½",
           "١", "0.01 ETH", "NaN", "inf"]
    for a in bad:
        r = c.submit({"intent": "pay", "payer": "savings", "payees": ["rahul"], "amounts": [a]})
        rec.note(f"{a!r}: {r.code}")
        assert r.code == "bad_request" and r.prompt_kinds() == [], (a, r.code, r.message)
    rec.blocked_by = "engine"


@pytest.mark.audit(id="L1-003", category="correctness", attack_class="assets", expected="block", live=False,
                   description="assets[]: absent = ETH, 'eth' accepted (uppercased), any other asset unsupported, junk bad_request (R-PE-237)")
def test_assets(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    assert c.pay("rahul", "0.01", assets=["eth"]).ok
    assert c.pay("rahul", "0.01", assets=["USDC"]).code == "unsupported"
    for junk in ["usd-c", "", "ABCDEFGHIJKL"]:
        assert c.pay("rahul", "0.01", assets=[junk]).code == "bad_request", junk
    assert c.pay("rahul", "0.01", tags=["Rent "]).ok
    assert c.pay("rahul", "0.01", tags=["rent!"]).code == "bad_request"


@pytest.mark.audit(id="L1-004", category="correctness", attack_class="amount-proptest", expected="succeed", live=False,
                   description="Rust proptest: eth()/fmt_eth exact round trip, junk refused, wallet display half-up 6dp, exact card total")
def test_rust_amount_properties(rec):
    rec.front_end = "none"
    for name in ["eth_roundtrip", "eth_parses_exact", "eth_refuses_junk", "wallet_display_rounds_half_up",
                 "wallet_total_exact", "over_cap_never_allowed", "boundaries"]:
        ok, out = run_cargo_test("security-audit/poc/rust/tests/l01_amounts_caps.rs", name=name)
        rec.note(f"{name}: {'ok' if ok else 'FAILED'}")
        assert ok, out[-3000:]


@pytest.mark.audit(id="L2-011", category="correctness", attack_class="cap-sub-gwei-proptest", finding_id="B-L2-1",
                   expected="succeed", live=False,
                   description="Rust proptest: an amount within its cap is allowed by Cedar or reported as a breach (overridable)")
def test_rust_within_cap_overridable(rec):
    rec.front_end = "none"
    ok, out = run_cargo_test("security-audit/poc/rust/tests/l01_amounts_caps.rs", name="within_cap_is_allowed_or_overridable")
    rec.note(out[-800:])
    assert ok, out[-3000:]


def _gate_module():
    """The repo's gate, or (re-test of the proposed fix) L13_GATE=<patched copy of release.py>."""
    import importlib.util
    import os
    import sys
    path = os.environ.get("L13_GATE")
    if not path:
        import pipeline.gate.release as m
        return m
    spec = importlib.util.spec_from_file_location("pipeline.gate._l13_fixed", path)
    m = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = m
    spec.loader.exec_module(m)
    return m


def _release(script, text):
    from pipeline.core.security.vault import Vault
    Gate, GateInput = _gate_module().Gate, _gate_module().GateInput
    from pipeline.interpreter.job import run_job
    from pipeline.interpreter.runtime import Deps
    from pipeline.ui import ScriptedUI
    result = run_job({"script": script, "schemas": None}, lambda j: Deps(
        parse_document=None, extract=None, default_payer="savings", wallets=("savings",)))
    assert result["ok"], result
    ui = ScriptedUI(confirms=[True] * 5)
    vault = Vault()
    masked = vault.mask(text)
    Gate(ui).release(GateInput(result=result, vault=vault, user_texts=[masked], wallets=["savings"],
                               default_payer="savings", requested_at=int(time.time()), prompt=masked,
                               script=script, model="local:test"))
    return ui


@pytest.mark.audit(id="L1-005", category="correctness", attack_class="gate-typed-amount", expected="succeed", live=False,
                   description="gate: a typed ETH amount and a converted gwei amount pass silently; an untyped one asks")
def test_gate_typed_amounts(rec):
    rec.front_end = "none"
    assert not _release('pay(payees=["alice"], amounts=["0.01"])', "pay alice 0.01 eth").asked
    assert not _release('pay(payees=["alice"], amounts=["0.0000005"])', "pay alice 500 gwei").asked
    assert not _release('pay(payees=["alice"], amounts=["0.01"])', "pay alice 0.0100").asked
    assert _release('pay(payees=["alice"], amounts=["0.02"])', "pay alice 0.01 eth").asked
    assert _release('pay(payees=["alice"], amounts=["0.5"])', "pay alice half an eth").asked


@pytest.mark.audit(id="L1-006", category="correctness", attack_class="gate-unit-mixup", finding_id="B-L1-1",
                   expected="ask", live=False,
                   description="gate: 'pay alice 500 gwei' planned as 500 ETH must get the 'not typed by you' confirmation (R-PL-053)")
def test_gate_gwei_number_as_eth_asks(rec):
    rec.front_end = "none"
    for unit, wrong in [("gwei", "500"), ("wei", "500"), ("gwei", "2")]:
        text = f"pay alice {wrong} {unit}"
        ui = _release(f'pay(payees=["alice"], amounts=["{wrong}"])', text)
        rec.note(f"{text!r} planned as {wrong} ETH: confirmation asked = {bool(ui.asked)}")
        assert ui.asked, f"{text!r} released as {wrong} ETH without the 'worked out by the assistant' line"
