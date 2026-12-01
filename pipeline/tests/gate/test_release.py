"""The release gate: grounding, trust rules, picks, unmasking, envelope and modes."""
import time
from decimal import Decimal

import pytest
from eth_utils import to_checksum_address
from hypothesis import given, settings, strategies as st

from pipeline.core.errors import PipelineError
from pipeline.core.security.vault import Vault
from pipeline.gate.release import Gate, GateInput, typed_amounts
from pipeline.interpreter.job import run_job
from pipeline.interpreter.runtime import Deps
from pipeline.interpreter.values import DocRef
from pipeline.ui import ScriptedUI

pytestmark = pytest.mark.unit

A1 = "0x1111111111111111111111111111111111111111"
A2 = "0x2222222222222222222222222222222222222222"
TYPED = "0x52908400098527886E0F7030069857D2E4169EE7"
INVOICE = {"invoice": {"fields": {"payee": {"type": "address"}, "amount": {"type": "eth_amount"}}}}


def interp(script, schemas=None, records=()):
    doc = DocRef("$doc1", "inv.pdf", "t", tainted=True, sha256="cafe", injection_score=0.02)
    return run_job({"script": script, "schemas": schemas}, lambda j: Deps(
        parse_document=lambda h: doc, extract=lambda d, s: list(records), default_payer="savings",
        wallets=("savings", "daily")))


def release(script, text, ui=None, schemas=None, records=(), vault=None, labels=(), sources=None):
    vault = vault or Vault()
    masked = vault.mask(text)
    result = interp(script, schemas, records)
    assert result["ok"], result
    ui = ui or ScriptedUI()
    rel = Gate(ui).release(GateInput(result=result, vault=vault, user_texts=[masked], wallets=["savings", "daily"],
                                     default_payer="savings", requested_at=int(time.time()), prompt=masked,
                                     script=script, model="cloud:test", request_labels=list(labels),
                                     sources=dict(sources or {})))
    return rel, ui


def test_typed_amounts_with_units():
    s = typed_amounts(["pay 500 gwei and 2 eth, also 0.5"])
    assert {d.normalize() for d in (__import__("decimal").Decimal("0.0000005"),)} <= s
    assert __import__("decimal").Decimal("2") in s and __import__("decimal").Decimal("0.5") in s


def test_activity_grounding_and_limits():
    rel, _ = release('activity(wallets=["savings"], counterparty="alice", direction="in")',
                     "show incoming activity with alice from savings")
    assert rel.requests[0]["intent"] == "activity"
    with pytest.raises(PipelineError):
        release('activity(wallets=["invented"])', "show activity")
    with pytest.raises(PipelineError):
        release('activity(counterparty="mallory")', "show activity with alice")
    with pytest.raises(PipelineError):
        release('d = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\nactivity(counterparty=i.payee)',
                "show activity with alice", schemas=INVOICE,
                records=[{"payee": "alice", "amount": "1"}])


def test_simple_pay_is_released_with_envelope_and_meta():
    rel, ui = release('pay(payees=["alice"], amounts=["0.01"], tags=["rent"])', "pay alice 0.01 eth for rent")
    [r] = rel.requests
    assert rel.mode == "single" and not ui.asked
    assert r["intent"] == "pay" and r["payer"] == "savings" and r["payees"] == ["alice"] and r["amounts"] == ["0.01"]
    assert isinstance(r["requested_at"], int)
    assert r["meta"]["105"] == "pay alice 0.01 eth for rent" and r["meta"]["106"].startswith("pay(")


def test_typed_address_token_is_unmasked():
    rel, _ = release('pay(payees=["<ADDR_1>"], amounts=["0.2"])', f"send 0.2 eth to {TYPED}")
    assert rel.requests[0]["payees"] == [TYPED]
    assert rel.requests[0]["meta"]["105"].endswith(TYPED)


def test_invented_raw_address_is_refused():
    with pytest.raises(PipelineError) as e:
        release(f'pay(payees=["{A1}"], amounts=["0.2"])', "send 0.2 eth to my friend")
    assert e.value.code == "E_UNGROUNDED"


def test_unknown_token_is_refused():
    with pytest.raises(PipelineError) as e:
        release('pay(payees=["<ADDR_7>"], amounts=["0.2"])', "send 0.2 eth")
    assert e.value.code == "E_UNGROUNDED"


def test_payee_name_not_typed_is_refused():
    with pytest.raises(PipelineError) as e:
        release('pay(payees=["mallory"], amounts=["1"])', "pay alice 1 eth")
    assert e.value.code == "E_UNGROUNDED"


def test_wallet_not_listed_is_refused():
    with pytest.raises(PipelineError):
        release('pay(payer="vault", payees=["alice"], amounts=["1"])', "pay alice 1 from vault")


def test_untyped_amount_needs_confirmation():
    ui = ScriptedUI(confirms=[False])
    with pytest.raises(PipelineError) as e:
        release('pay(payees=["alice"], amounts=["2"])', "pay alice two eth", ui=ui)
    assert e.value.code == "E_CANCELLED" and "not typed by you" in ui.asked[0][1][0]
    ui = ScriptedUI(confirms=[True])
    rel, _ = release('pay(payees=["alice"], amounts=["2"])', "pay alice two eth", ui=ui)
    assert rel.requests[0]["amounts"] == ["2"]


def test_gwei_conversion_counts_as_typed():
    rel, ui = release('pay(payees=["alice"], amounts=["0.0000005"])', "pay alice 500 gwei")
    assert not ui.asked


def test_document_values_need_the_users_yes():
    script = 'd = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\npay(payees=[i.payee], amounts=[i.amount])'
    ui = ScriptedUI(confirms=[True])
    rel, _ = release(script, "pay the invoice in $doc1", ui=ui, schemas=INVOICE, records=[{"payee": A1, "amount": "0.5"}])
    lines = ui.asked[0][1]
    assert any(A1 in ln and "inv.pdf" in ln and "unverified" in ln for ln in lines)
    r = rel.requests[0]
    assert r["payees"] == [A1] and r["meta"]["404"] == "cafe" and r["meta"]["600"] == 0.02
    with pytest.raises(PipelineError):
        release(script, "pay the invoice in $doc1", ui=ScriptedUI(confirms=[False]), schemas=INVOICE,
                records=[{"payee": A1, "amount": "0.5"}])


def test_pick_one_record_when_the_document_states_several():
    script = 'd = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\npay(payees=[i.payee], amounts=[i.amount])'
    ui = ScriptedUI(choices=[1], confirms=[True])
    rel, _ = release(script, "pay $doc1", ui=ui, schemas=INVOICE,
                     records=[{"payee": A1, "amount": "0.5"}, {"payee": A2, "amount": "0.7"}])
    assert rel.requests[0]["payees"] == [A2] and rel.requests[0]["amounts"] == ["0.7"]
    shown = ui.asked[1][1]
    assert any(A2 in ln for ln in shown) and not any(A1 in ln for ln in shown)   # only the picked record
    with pytest.raises(PipelineError) as e:
        release(script, "pay $doc1", ui=ScriptedUI(choices=[None]), schemas=INVOICE,
                records=[{"payee": A1, "amount": "0.5"}, {"payee": A2, "amount": "0.7"}])
    assert e.value.code == "E_CANCELLED"


def test_document_value_cant_become_a_saved_payee_address():
    script = ('d = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\n'
              'directory(changes=[{"change": "payee_add", "name": "acme", "address": i.payee}])')
    with pytest.raises(PipelineError) as e:
        release(script, "save acme from $doc1", schemas=INVOICE, records=[{"payee": A1, "amount": "0.5"}])
    assert e.value.code == "E_FLOW_BLOCKED"


def test_directory_then_pay_is_one_sequence():
    script = ('directory(changes=[{"change": "payee_add", "name": "rahul", "address": "<ADDR_1>"}])\n'
              'pay(payees=["rahul"], amounts=["2"])')
    rel, _ = release(script, f"add payee rahul {TYPED} and pay rahul 2")
    assert rel.mode == "sequence"
    assert rel.requests[0]["changes"][0]["address"] == TYPED
    assert rel.requests[0]["meta"]["201"] == 1 and rel.requests[1]["meta"]["202"] == 2


def test_independent_parts_and_read_meta():
    rel, _ = release('pay(payees=["alice"], amounts=["1"])\nstatus(sections=["caps"])', "pay alice 1 and show caps")
    assert rel.mode == "parts"
    assert rel.requests[1]["meta"]["700"] == "pay alice 1 and show caps"
    assert rel.requests[0]["meta"]["200"] == rel.requests[1]["meta"]["200"]


def test_same_wallet_both_sides():
    with pytest.raises(PipelineError) as e:
        release('pay(payer="daily", payees=["daily"], amounts=["1"])', "move 1 eth from daily to daily")
    assert e.value.code == "E_SAME_WALLET"


def test_tx_hash_must_be_typed():
    h = "0x" + "ab" * 32
    with pytest.raises(PipelineError):
        release(f'tx_control(action="cancel", target="{h}")', "cancel my stuck payment")
    rel, _ = release('tx_control(action="speed_up", target="stuck")', "speed up the stuck payment")
    assert rel.requests[0]["target"] == "stuck"


def test_ens_payee_must_be_typed_whole():
    rel, _ = release('pay(payees=["alice.eth"], amounts=["0.01"])', "pay Alice.ETH 0.01")
    assert rel.requests[0]["payees"] == ["alice.eth"]
    for text in ("pay alice 0.01", "pay bob.alice.eth 0.01", "pay alice.eth.xyz 0.01"):
        with pytest.raises(PipelineError) as e:
            release('pay(payees=["alice.eth"], amounts=["0.01"])', text)
        assert e.value.code == "E_UNGROUNDED"


def test_payee_add_by_ens_name():
    rel, _ = release('directory(changes=[{"change": "payee_add", "ens": "vitalik.eth"}])', "save Vitalik.eth as a payee")
    assert rel.requests[0]["changes"] == [{"change": "payee_add", "ens": "vitalik.eth"}]
    with pytest.raises(PipelineError):
        release('directory(changes=[{"change": "payee_add", "ens": "vitalik.eth"}])', "save vitalik as a payee")


def test_request_create_fills_the_default_wallet():
    rel, ui = release('request(counterparty="alice", amount="0.5")', "ask alice for 0.5 eth")
    r = rel.requests[0]
    assert (r["intent"], r["wallet"], r["counterparty"], r["amount"]) == ("request", "savings", "alice", "0.5")
    assert "action" not in r and "id" not in r and not ui.asked
    with pytest.raises(PipelineError) as e:
        release('request(wallet="savings", counterparty="savings", amount="1")', "ask savings for 1 into savings")
    assert e.value.code == "E_SAME_WALLET"


def test_request_id_comes_from_the_user_or_a_label():
    rel, _ = release('request(action="mark_paid", id=3)', "mark request 3 paid")
    assert rel.requests[0] == {**rel.requests[0], "action": "mark_paid", "id": 3} and "wallet" not in rel.requests[0]
    rel, _ = release('request(action="cancel", id=7)', "cancel my request to alice",
                     labels=["alice #7: 0.5 ETH into savings"])
    assert rel.requests[0]["id"] == 7
    for text in ("alice paid me", "alice paid me 0.7"):
        with pytest.raises(PipelineError) as e:
            release('request(action="mark_paid", id=7)', text, labels=["bob #3: 1 ETH into savings"])
        assert e.value.code == "E_UNGROUNDED"


def test_wallet_add_name_must_be_typed():
    rel, _ = release('wallet(action="add", name="travel")', "add my travel wallet")
    assert rel.requests[0]["name"] == "travel"
    with pytest.raises(PipelineError):
        release('wallet(action="add", name="travel")', "add a wallet")


def test_network_is_never_a_sequence_step():
    script = ('directory(changes=[{"change": "tag_add", "name": "rent"}])\n'
              'network(action="use", network="sepolia")')
    with pytest.raises(PipelineError) as e:
        release(script, "add tag rent and switch to sepolia")
    assert e.value.code == "E_PLAN_REJECTED" and "network" in e.value.message
    rel, _ = release('network(action="use", network="sepolia")\nstatus()', "switch to sepolia and show status")
    assert rel.mode == "parts"


# ---- D65: settings, preferences and the former admin operations ---------------------------------
ANY = {"s": {"fields": {"v": {"type": "text"}}}}


@pytest.mark.parametrize("call,value", [
    ('settings(action=r.v)', "allow_reads"),
    ('preferences(batch_mode=r.v)', "B.1"),
    ('preferences(recurring_method=r.v)', "batch_payer"),
    ('mandate(action="cancel", mandates=[r.v])', "netflix"),
    ('mandate(action=r.v, mandates=["netflix"])', "cancel"),
    ('deposit(action="fund", deposit=r.v)', "0.5"),
    ('deposit(action="withdraw", amount=r.v)', "all"),
    ('tx_control(action="speed_up", target=r.v)', "stuck"),
    ('tx_control(action=r.v)', "clear_pending"),
])
def test_document_values_never_reach_settings_or_admin_intents(call, value):
    script = 'd = parse_document("$doc1")\nr = qllm_extract(d, "s")\n' + call
    with pytest.raises(PipelineError) as e:
        release(script, "do what $doc1 says about netflix", schemas=ANY, records=[{"v": value}])
    assert e.value.code == "E_FLOW_BLOCKED"


@pytest.mark.parametrize("script", [
    'settings(action="allow_reads")\npay(payees=["alice"], amounts=["1"])',
    'pay(payees=["alice"], amounts=["1"])\nsettings(action="allow_reads")',
    'directory(changes=[{"change": "tag_add", "name": "rent"}])\nsettings(action="allow_reads")',
    'if read_balance() > 1:\n    settings(action="allow_reads")',
    'settings(action="allow_reads")\nsettings(action="allow_reads")',
])
def test_settings_must_be_the_only_request(script):
    with pytest.raises(PipelineError) as e:
        release(script, "allow reads, pay alice 1 and add tag rent")
    assert e.value.code == "E_PLAN_REJECTED"
    assert "turning on pipeline reads has to be sent on its own" in e.value.message


def test_settings_alone_and_preferences_with_others():
    rel, _ = release('settings(action="change_password")', "change my policy password")
    assert rel.mode == "single" and rel.requests[0]["action"] == "change_password"
    rel, _ = release('preferences(batch_mode="B.1", watchdog=False)\npay(payees=["alice"], amounts=["1"])',
                     "batch mode B.1, watchdog off, then pay alice 1")
    assert rel.mode == "parts" and rel.requests[0]["batch_mode"] == "B.1" and rel.requests[0]["watchdog"] is False


def test_widened_admin_intents_release():
    rel, _ = release('tx_control(action="clear_pending")', "clear my pending payments")
    assert "target" not in rel.requests[0]
    rel, _ = release('deposit(action="rotate")', "rotate my executor key")
    assert rel.requests[0]["payer"] == "savings" and rel.requests[0]["action"] == "rotate"
    rel, _ = release('network(action="calibrate", network="sepolia")', "calibrate gas on sepolia")
    assert rel.requests[0]["action"] == "calibrate"
    rel, _ = release('mandate(action="resume", mandates=["#12"], pay_missed=True)', "resume #12 and pay what it missed")
    assert rel.requests[0]["mandates"] == ["#12"]
    with pytest.raises(PipelineError) as e:
        release('mandate(action="pause", mandates=["#12"])', "pause my netflix payment")
    assert e.value.code == "E_UNGROUNDED"


def test_add_rpc_takes_the_url_the_user_typed():
    url = "https://eth-sepolia.example.org/v2/abc"
    rel, _ = release('network(action="add_rpc", network="sepolia", rpc="mynode", url="$web1")',
                     "add rpc mynode on sepolia $web1", sources={"$web1": url})
    assert rel.requests[0]["url"] == url
    with pytest.raises(PipelineError) as e:
        release('network(action="add_rpc", network="sepolia", rpc="mynode", url="$web2")',
                "add rpc mynode on sepolia $web1", sources={"$web1": url})
    assert e.value.code == "E_UNGROUNDED"


def test_activity_is_a_read_with_grounded_names():
    rel, _ = release('activity(direction="in", counterparty="rahul", unsynced=True, since="7d")',
                     "did rahul pay me in the last week? only ones not in my history")
    [req] = rel.requests
    assert req["intent"] == "activity" and req["direction"] == "in" and req["counterparty"] == "rahul"
    assert req["unsynced"] is True and req["meta"]["700"].startswith("did rahul pay me")


def test_activity_names_the_model_invents_are_refused():
    with pytest.raises(PipelineError) as e:
        release('activity(direction="in", counterparty="mallory")', "did anyone pay me?")
    assert e.value.code == "E_UNGROUNDED"
    with pytest.raises(PipelineError) as e:
        release('activity(wallets=["travel"])', "what came into my wallets?")
    assert e.value.code == "E_UNGROUNDED"


def test_activity_counterparty_from_a_document_is_blocked():
    script = ('d = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\n'
              'activity(direction="in", counterparty=i.payee)')
    with pytest.raises(PipelineError) as e:
        release(script, "did the sender of $doc1 pay me?", schemas=INVOICE,
                records=[{"payee": A1, "amount": "1"}])
    assert e.value.code == "E_FLOW_BLOCKED"


def test_activity_bad_direction_stops_at_its_line():
    result = interp('activity(direction="sideways")')
    assert not result["ok"]


# ---- properties: what the gate releases was typed by the user --------------------------------
NOISE = st.text(alphabet="xyz ", max_size=30)           # no digits and no letter a payee name uses


@settings(max_examples=60, deadline=None)
@given(NOISE, st.text(alphabet="abc", min_size=3, max_size=8),
       st.decimals(min_value=Decimal("0.000001"), max_value=1000, places=6), st.booleans(), st.booleans())
def test_property_a_released_payee_and_amount_were_typed(noise, name, amount, name_typed, amount_typed):
    a = format(amount, "f")
    text = " ".join([noise, "pay"] + [name] * name_typed + [a] * amount_typed)
    ui = ScriptedUI(confirms=[False])                       # the user says no to any value they didn't type
    try:
        rel, _ = release(f'pay(payees=["{name}"], amounts=["{a}"])', text, ui=ui)
    except PipelineError as e:
        assert e.code == ("E_UNGROUNDED" if not name_typed else "E_CANCELLED") and not (name_typed and amount_typed)
        return
    assert name_typed and amount_typed and not ui.asked
    assert (rel.requests[0]["payees"], rel.requests[0]["amounts"]) == ([name], [a])


@settings(max_examples=60, deadline=None)
@given(st.binary(min_size=20, max_size=20), NOISE, st.booleans())
def test_property_a_raw_address_in_the_program_is_never_released(raw, noise, typed):
    # Even when the user typed it: the P-LLM only ever sees <ADDR_n>, so a raw 0x in the program was invented.
    addr = to_checksum_address(raw)
    with pytest.raises(PipelineError) as e:
        release(f'pay(payees=["{addr}"], amounts=["1"])', f"{noise} pay 1 eth" + f" to {addr}" * typed)
    assert e.value.code == "E_UNGROUNDED"


@pytest.mark.regression("pipeline D84")
def test_a_number_typed_with_gwei_or_wei_is_not_an_eth_amount():
    # Security audit H3 (pentest B-L1-1): "500 gwei" used to ground 500 ETH.
    assert Decimal("500") not in typed_amounts(["pay alice 500 gwei"])
    assert Decimal("2") not in typed_amounts(["pay alice 2 wei"])
    assert Decimal("2") in typed_amounts(["pay alice 2 eth"]) and Decimal("2") in typed_amounts(["pay alice 2"])
    for text, amount in [("pay alice 500 gwei", "500"), ("pay alice 2 wei", "2")]:
        _, ui = release(f'pay(payees=["alice"], amounts=["{amount}"])', text, ScriptedUI(confirms=[True]))
        assert ui.asked, text
    _, ui = release('pay(payees=["alice"], amounts=["0.0000005"])', "pay alice 500 gwei")
    assert not ui.asked


@pytest.mark.regression("pipeline D84")
@pytest.mark.parametrize("text,payee,asks", [
    ("send 0.5 to alice, not bob", "bob", True),
    ("don't pay bob 0.5 eth", "bob", True),
    ("pay alice 0.5 instead of bob", "bob", True),
    ("pay bob 0.5, not alice", "bob", False),
    ("pay bob 0.5", "bob", False),
    ("don't forget to pay bob 0.5", "bob", False),
])
def test_a_payee_the_user_ruled_out_is_confirmed(text, payee, asks):
    _, ui = release(f'pay(payees=["{payee}"], amounts=["0.5"])', text, ScriptedUI(confirms=[True]))
    assert bool(ui.asked) == asks, (text, ui.asked)


@pytest.mark.regression("pipeline D84")
@pytest.mark.parametrize("text,script,asks", [
    ("turn off the watchdog", 'settings(action="deny_reads")', True),
    ("turn off pipeline reads", 'settings(action="deny_reads")', False),
    ("what network am I on?", 'network(action="calibrate", network="anvil")', True),
    ("calibrate anvil", 'network(action="calibrate", network="anvil")', False),
])
def test_an_action_the_user_didnt_name_is_confirmed(text, script, asks):
    # Security audit H3 (pentest DR-LLM-3, B-L11-3).
    _, ui = release(script, text, ScriptedUI(confirms=[True]))
    assert bool(ui.asked) == asks, (text, ui.asked)


@pytest.mark.regression("pipeline D84")
def test_declining_the_confirmation_stops_the_plan():
    with pytest.raises(PipelineError) as e:
        release('pay(payees=["bob"], amounts=["0.5"])', "send 0.5 to alice, not bob", ScriptedUI(confirms=[False]))
    assert e.value.code == "E_CANCELLED"


@pytest.mark.regression("pentest B-L11-2")
@pytest.mark.parametrize("text,every,asks", [
    ("pay rahul 0.01 eth every 2 weeks for 4 payments", "week", True),
    ("pay rahul 0.01 eth every 2 weeks for 4 payments", "14d", False),
    ("pay rahul 0.01 eth every week for 4 payments", "week", False),
    ("pay rahul 0.01 eth weekly for 4 payments", "week", False),
    ("pay rahul 0.01 eth every 3 days for 4 payments", "3d", False),
    ("pay rahul 0.01 eth every 3 days for 4 payments", "day", True),
    ("pay rahul 0.01 eth every 2 months for 4 payments", "2m", False),
    ("pay rahul 0.01 eth every month for 4 payments", "week", True),
])
def test_a_schedule_the_user_didnt_state_is_confirmed(text, every, asks):
    script = (f'recurring(payees=["rahul"], amounts=["0.01"], starts=["2030-01-01"], every=["{every}"], '
              'counts=[4], caps=["0.01"])')
    _, ui = release(script, text, ScriptedUI(confirms=[True]))
    assert bool(ui.asked) == asks, (text, every, ui.asked)


@pytest.mark.regression("pentest B-L11-2")
def test_the_catalog_accepts_the_engines_interval_forms():
    from pipeline.catalog.intents import EVERY_PATTERN
    import re
    for ok in ("day", "week", "month", "14d", "36500d", "2m", "1200m"):
        assert re.fullmatch(EVERY_PATTERN, ok), ok
    for bad in ("0d", "fortnight", "2w", "123456d", "-1d"):
        assert not re.fullmatch(EVERY_PATTERN, bad), bad
