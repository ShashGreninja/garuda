"""The release gate: grounding, trust rules, picks, unmasking, envelope and modes."""
import time
from decimal import Decimal

import pytest
from eth_utils import to_checksum_address
from hypothesis import given, settings, strategies as st

from pipeline.core.errors import PipelineError
from pipeline.core.security.vault import Vault
from pipeline.gate.release import Gate, GateInput, _unmask, typed_amounts, typed_word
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


def release(script, text, ui=None, schemas=None, records=(), vault=None, labels=(), sources=None, earlier=()):
    """`text` is this message; `earlier`, the user's messages before it in the conversation."""
    vault = vault or Vault()
    masked = vault.mask(text)
    result = interp(script, schemas, records)
    assert result["ok"], result
    ui = ui or ScriptedUI()
    texts = [vault.mask(t) for t in earlier] + [masked]
    rel = Gate(ui).release(GateInput(result=result, vault=vault, user_texts=texts, wallets=["savings", "daily"],
                                     default_payer="savings", requested_at=int(time.time()), prompt=masked,
                                     script=script, model="cloud:test", request_labels=list(labels),
                                     sources=dict(sources or {})))
    return rel, ui


def test_typed_amounts_with_units():
    s = typed_amounts(["pay 500 gwei and 2 eth, also 0.5"])
    assert {d.normalize() for d in (__import__("decimal").Decimal("0.0000005"),)} <= s
    assert __import__("decimal").Decimal("2") in s and __import__("decimal").Decimal("0.5") in s


def test_rate_preserves_assets_and_explicit_amount():
    with pytest.raises(PipelineError):
        release('rate(base="USDC", quote="ETH")', "what is 1 USDT in ETH")
    rel, _ = release('rate(base="USDT", quote="ETH")', "what is 1 USDT in ETH")
    assert rel.requests[0]["amount"] == "1"
    with pytest.raises(PipelineError):
        release('rate(base="USDT", quote="ETH", amount="10")', "what is 1 USDT in ETH")
    rel, _ = release('rate(base="USDT", quote="ETH", amount="1")', "what is 1 USDT in ETH")
    assert rel.requests[0]["base"] == "USDT" and rel.requests[0]["amount"] == "1"


def test_rate_correction_does_not_silently_keep_wrong_asset():
    with pytest.raises(PipelineError):
        release('rate(base="USDC", quote="ETH")', "I asked for USDT, you gave me USDC in ETH")
    rel, _ = release('rate(base="USDT", quote="ETH")', "I asked for USDT, you gave me USDC in ETH")
    assert rel.requests[0]["base"] == "USDT"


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
    assert not {"200", "201", "202"} & set(r["meta"])   # part numbers are only for several requests


def test_typed_address_token_is_unmasked():
    rel, _ = release('pay(payees=["<ADDR_1>"], amounts=["0.2"])', f"send 0.2 eth to {TYPED}")
    assert rel.requests[0]["payees"] == [TYPED]
    assert rel.requests[0]["meta"]["105"].endswith(TYPED)


def test_invented_raw_address_is_refused():
    with pytest.raises(PipelineError) as e:
        release(f'pay(payees=["{A1}"], amounts=["0.2"])', "send 0.2 eth to my friend")
    assert e.value.code == "E_UNGROUNDED" and "an address" in e.value.message


def test_an_unknown_token_is_never_grounded_or_unmasked():
    # The interpreter already refuses a token in typed fields; the gate must not rely on that.
    vault = Vault()
    known = vault.mask(TYPED)
    g = GateInput(result={}, vault=vault, user_texts=["cancel <ADDR_7>"], wallets=[], default_payer=None,
                  requested_at=0, prompt="", script="", model="")
    with pytest.raises(PipelineError) as e:
        Gate(ScriptedUI())._check_literal("target", "typed", "<ADDR_9>", g, set(), [])
    assert e.value.code == "E_UNGROUNDED"
    Gate(ScriptedUI())._check_literal("target", "typed", known, g, set(), [])   # a token the user typed
    assert _unmask("<ADDR_9>", vault) == "<ADDR_9>" and _unmask(" <ADDR_9> ", vault) == " <ADDR_9> "
    assert _unmask(f"to {known} and <ADDR_9>", vault) == f"to {TYPED} and <ADDR_9>"


def test_typed_word_never_grounds_an_empty_value():
    assert not typed_word("", ["pay alice 1"]) and not typed_word("  ", ["pay alice 1"])
    assert typed_word("Alice", ["pay alice 1"]) and not typed_word("ali", ["pay alice 1"])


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


def test_usdc_is_released_when_the_user_typed_it():
    """Policy engine D187: a USDC payment keeps its amount in USDC."""
    rel, ui = release('pay(payees=["alice"], amounts=["10"], assets=["USDC"])', "pay alice 10 usdc")
    assert not ui.asked
    assert rel.requests[0]["assets"] == ["USDC"] and rel.requests[0]["amounts"] == ["10"]


def test_usdc_typed_but_paid_as_eth_is_refused():
    """The gap D187 closes: the amount is grounded, so 10 ETH would have gone out."""
    with pytest.raises(PipelineError) as e:
        release('pay(payees=["alice"], amounts=["10"])', "pay alice 10 usdc")
    assert e.value.code == "E_PLAN_REJECTED"


def test_usdc_the_user_never_typed_is_refused():
    with pytest.raises(PipelineError) as e:
        release('pay(payees=["alice"], amounts=["10"], assets=["USDC"])', "pay alice 10")
    assert e.value.code == "E_UNGROUNDED"


def test_usdc_amount_has_at_most_six_decimals():
    """Refused at the interpreter's line check, before the gate."""
    result = interp('pay(payees=["alice"], amounts=["0.0000001"], assets=["USDC"])')
    assert not result["ok"] and "6 decimals" in str(result)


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


# ---- USDT (policy engine D186) ----------------------------------------------------------------
def test_usdt_pay_in_dollars_is_released_with_no_confirm():
    rel, ui = release('pay(payees=["kabir"], amounts=["20"], assets=["USDT"], tags=["food"])',
                      "pay kabir 20 dollars in usdt for dinner")
    [r] = rel.requests
    assert not ui.asked, "20 and usdt were both typed"
    assert r["assets"] == ["USDT"] and r["amounts"] == ["20"] and r["tags"] == ["food"]


def test_usdt_amount_glued_to_the_unit_is_typed():
    rel, ui = release('pay(payees=["kabir"], amounts=["20"], assets=["USDT"])', "send kabir 20usdt")
    assert not ui.asked and rel.requests[0]["assets"] == ["USDT"]


@pytest.mark.parametrize("text", ["pay kabir 20 dollars", "pay kabir 20 eth", "pay kabir $20", "pay kabir 20 usdtx"])
def test_the_model_never_picks_usdt_on_its_own(text):
    with pytest.raises(PipelineError) as e:
        release('pay(payees=["kabir"], amounts=["20"], assets=["USDT"])', text)
    assert e.value.code == "E_UNGROUNDED" and "USDT" in str(e.value)


def test_eth_is_always_a_grounded_asset():
    rel, _ = release('pay(payees=["kabir"], amounts=["0.01"], assets=["ETH"])', "pay kabir 0.01")
    assert rel.requests[0]["assets"] == ["ETH"]


def test_usdt_and_eth_in_one_pay_are_released():
    # Policy engine D187: one pay may mix assets; each token is grounded by the user's text.
    rel, _ = release('pay(payees=["kabir", "alice"], amounts=["20", "0.01"], assets=["USDT", "ETH"])',
                     "pay kabir 20 usdt and alice 0.01 eth")
    assert rel.requests[0]["assets"] == ["USDT", "ETH"]


def test_dollars_without_a_token_are_never_paid_as_eth():
    for text in ("pay alice 20 dollars", "pay alice $20"):
        with pytest.raises(PipelineError) as e:
            release('pay(payees=["alice"], amounts=["20"])', text)
        assert e.value.code == "E_PLAN_REJECTED", text
    rel, _ = release('pay(payees=["alice"], amounts=["20"], assets=["USDT"])', "pay alice 20 dollars in usdt")
    assert rel.requests[0]["assets"] == ["USDT"]


@pytest.mark.regression("pipeline D119")
@pytest.mark.parametrize("earlier", ["how much usdc is 0.01 eth?", "what's the usdt rate?", "my rent is 500 dollars",
                                     "is $5 a lot of gas?"])
def test_a_token_or_dollars_in_an_earlier_message_dont_stop_an_eth_payment(earlier):
    # The whole conversation used to count: one rate question about USDC refused every later ETH payment.
    rel, ui = release('pay(payees=["alice"], amounts=["0.01"])', "pay alice 0.01", earlier=[earlier])
    assert rel.requests[0]["amounts"] == ["0.01"] and rel.requests[0].get("assets") in (None, ["ETH"])
    assert not ui.asked


@pytest.mark.regression("pipeline D119")
@pytest.mark.parametrize("earlier", ["pay alice 10 usdc", "pay alice 10 dollars", "pay alice $10"])
def test_an_amount_typed_only_as_a_token_or_dollars_is_never_paid_in_eth(earlier):
    # Narrowing the token rule to this message must not let an earlier "10 usdc" become 10 ETH.
    with pytest.raises(PipelineError) as e:
        release('pay(payees=["alice"], amounts=["10"])', "yes, just send it", earlier=[earlier])
    assert e.value.code == "E_PLAN_REJECTED" and "you wrote 10 in" in e.value.message


@pytest.mark.regression("pipeline D119")
def test_a_token_named_in_this_message_must_still_be_paid_as_that_token():
    with pytest.raises(PipelineError) as e:
        release('pay(payees=["alice"], amounts=["10"])', "in usdc please", earlier=["pay alice 10"])
    assert e.value.code == "E_PLAN_REJECTED" and "USDC" in e.value.message
    rel, _ = release('pay(payees=["alice"], amounts=["10"], assets=["USDC"])', "in usdc please",
                     earlier=["pay alice 10"])
    assert rel.requests[0]["assets"] == ["USDC"]


@pytest.mark.regression("pipeline D119")
def test_the_same_number_typed_bare_too_is_grounded_for_eth():
    rel, _ = release('pay(payees=["kabir", "alice"], amounts=["10", "10"], assets=["USDC", "ETH"])',
                     "pay kabir 10 usdc and alice 10")
    assert rel.requests[0]["assets"] == ["USDC", "ETH"]


@pytest.mark.regression("pipeline D119")
def test_a_recurring_payment_typed_in_a_token_is_not_set_up_in_eth():
    with pytest.raises(PipelineError) as e:
        release('recurring(payees=["netflix"], amounts=["10"], starts=["2099-01-01"], every=["month"], '
                'counts=[12], caps=["10"])', "pay netflix 10 usdt every month from 2099-01-01 for 12 months")
    assert e.value.code == "E_PLAN_REJECTED"


def test_too_many_usdt_decimals_stop_at_their_line():
    result = interp('pay(payees=["kabir"], amounts=["20.0000001"], assets=["USDT"])')
    assert not result["ok"] and "a USDT amount has at most 6 decimals" in result["error"]["message"]


def test_a_document_never_sets_the_asset():
    schemas = {"s": {"fields": {"asset": {"type": "text"}}}}
    script = ('d = parse_document("$doc1")\nr = qllm_extract(d, "s")\n'
              'pay(payees=["kabir"], amounts=["20"], assets=[r.asset])')
    with pytest.raises(PipelineError) as e:
        release(script, "pay kabir 20 usdt as $doc1 says", schemas=schemas, records=[{"asset": "USDT"}])
    assert e.value.code == "E_FLOW_BLOCKED"


def test_usdt_request_and_usdt_caps():
    rel, _ = release('request(counterparty="kabir", amount="12.5", asset="USDT")', "request 12.5 usdt from kabir")
    assert rel.requests[0]["asset"] == "USDT" and rel.requests[0]["wallet"] == "savings"
    rel, _ = release('directory(changes=[{"change": "payee_set_cap", "name": "kabir", "usdt_tx_cap": "25"}])',
                     "limit kabir to 25 usdt per payment")
    assert rel.requests[0]["changes"][0] == {"change": "payee_set_cap", "name": "kabir", "usdt_tx_cap": "25"}
    # A token the user never typed is not the model's to pick.
    with pytest.raises(PipelineError) as e:
        release('request(counterparty="kabir", amount="12.5", asset="USDT")', "request 12.5 from kabir")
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


# ---- units and negation (pipeline D122, audit H3) ------------------------------------------

@pytest.mark.regression("pipeline D122", "H3")
@pytest.mark.parametrize("text,amount", [("pay alice 500 gwei", "500"), ("pay alice 2 wei", "2"),
                                         ("send alice 3 gwei", "3")])
def test_a_number_typed_in_gwei_or_wei_never_becomes_that_many_eth(text, amount):
    with pytest.raises(PipelineError) as e:
        release(f'pay(payees=["alice"], amounts=["{amount}"])', text)
    assert e.value.code == "E_PLAN_REJECTED" and f"you wrote {amount} in" in e.value.message


@pytest.mark.regression("pipeline D122", "H3")
def test_units_still_ground_what_they_mean():
    for script, text in [('pay(payees=["alice"], amounts=["0.0000005"])', "pay alice 500 gwei"),
                         ('pay(payees=["alice"], amounts=["2"])', "pay alice 2 eth"),
                         ('pay(payees=["alice"], amounts=["2"])', "pay alice 2"),
                         ('pay(payees=["kabir"], amounts=["20"], assets=["USDT"])', "pay kabir $20 in usdt")]:
        rel, ui = release(script, text)
        assert not ui.asked, (text, ui.asked)


@pytest.mark.regression("pipeline D122")
def test_a_cap_typed_in_eth_is_confirmed_for_the_token_caps_not_refused():
    # The planner sets ETH, USDC and USDT caps together; "0.5 eth" for the USDC cap is asked about.
    ui = ScriptedUI(confirms=[True])
    rel, _ = release('directory(changes=[{"change": "payee_set_cap", "name": "alice", "weekly_cap": "0.5", '
                     '"usdc_weekly_cap": "0.5", "usdt_weekly_cap": "0.5"}])', "cap alice at 0.5 eth a week", ui=ui)
    [(_, lines)] = ui.asked
    # The ETH cap was typed in ETH, so only the two token caps are asked about.
    assert [ln.split(" = ")[0] for ln in lines] == ["changes[0].usdc_weekly_cap", "changes[0].usdt_weekly_cap"], lines
    assert all("you wrote 0.5 in ETH" in ln for ln in lines), lines


@pytest.mark.regression("pipeline D122", "H3")
@pytest.mark.parametrize("text", ["send 0.5 to alice, not bob", "don't pay bob 0.5", "pay alice 0.5 instead of bob",
                                  "never send bob 0.5"])
def test_a_payee_the_user_negated_is_asked_about(text):
    ui = ScriptedUI(confirms=[False])
    with pytest.raises(PipelineError) as e:
        release('pay(payees=["bob"], amounts=["0.5"])', text, ui=ui)
    assert e.value.code == "E_CANCELLED"
    [(_, lines)] = ui.asked
    assert any("payees[0] = bob" in ln and "not" in ln for ln in lines), lines


@pytest.mark.regression("pipeline D122")
@pytest.mark.parametrize("text", ["pay bob 0.5, not alice", "pay bob 0.5", "don't forget: pay bob 0.5"])
def test_a_payee_named_without_a_negation_is_not_asked_about(text):
    rel, ui = release('pay(payees=["bob"], amounts=["0.5"])', text)
    assert not ui.asked and rel.requests[0]["payees"] == ["bob"]


# ---- record numbers and whole words (pipeline D123) ----------------------------------------

@pytest.mark.regression("pipeline D123")
@pytest.mark.parametrize("text", ["pause mandate 3", "pause #3", "pause # 3", "pause number 3"])
def test_a_mandate_number_typed_as_a_reference_is_grounded(text):
    rel, _ = release('mandate(action="pause", mandates=["#3"])', text)
    assert rel.requests[0]["mandates"] == ["#3"]


@pytest.mark.regression("pipeline D123")
@pytest.mark.parametrize("text", ["pay alice 0.3 and pause netflix", "pause netflix, 3 days late", "pause #33"])
def test_a_number_that_isnt_a_reference_doesnt_ground_a_mandate(text):
    with pytest.raises(PipelineError) as e:
        release('mandate(action="pause", mandates=["#3"])', text)
    assert e.value.code == "E_UNGROUNDED"


@pytest.mark.regression("pipeline D123")
def test_a_request_number_needs_a_reference_or_a_label():
    rel, _ = release('request(action="mark_paid", id=3)', "mark request #3 paid")
    assert rel.requests[0]["id"] == 3
    with pytest.raises(PipelineError) as e:
        release('request(action="mark_paid", id=3)', "mark the 3 eth request paid")
    assert e.value.code == "E_UNGROUNDED"


@pytest.mark.regression("pipeline D123")
def test_typed_values_are_whole_words():
    from pipeline.gate.release import typed_whole
    assert typed_whole("mynode", ["use mynode for sepolia"]) and typed_whole("usdc", ["20usdc"])
    assert not typed_whole("al", ["pay alice"]) and not typed_whole("$web1", ["add $web10"])
    assert not typed_whole("node", ["use mynode"])


# ---- wallet limits and the new preferences (policy engine D205-D207) -------------------------

@pytest.mark.regression("policy engine D205")
def test_a_wallet_limit_is_released_with_its_amounts_grounded():
    rel, ui = release('directory(changes=[{"change": "wallet_set_cap", "name": "savings", "weekly_cap": "1", '
                      '"usdc_weekly_cap": "1000", "usdt_weekly_cap": "1000"}])',
                      "limit savings to 1 eth, 1000 usdc and 1000 usdt a week")
    assert not ui.asked
    [ch] = rel.requests[0]["changes"]
    assert (ch["change"], ch["name"], ch["weekly_cap"]) == ("wallet_set_cap", "savings", "1")
    # A wallet the engine doesn't list is refused like any payer.
    with pytest.raises(PipelineError) as e:
        release('directory(changes=[{"change": "wallet_set_cap", "name": "travel", "weekly_cap": "1", '
                '"usdc_weekly_cap": "1", "usdt_weekly_cap": "1"}])', "limit travel to 1 eth 1 usdc 1 usdt")
    assert e.value.code == "E_UNGROUNDED"


@pytest.mark.regression("policy engine D206", "policy engine D207")
def test_the_unsaved_payee_rule_and_the_cool_off_are_released():
    rel, ui = release('preferences(unsaved_payees="block", payee_cooloff_hours=24)',
                      "only pay saved payees, and wait 24 hours before paying a new one")
    assert not ui.asked
    assert (rel.requests[0]["unsaved_payees"], rel.requests[0]["payee_cooloff_hours"]) == ("block", 24)
    # A cool-off nobody typed is asked about.
    ui = ScriptedUI(confirms=[True])
    rel, _ = release('preferences(payee_cooloff_hours=48)', "make new payees wait a bit", ui=ui)
    assert any("payee_cooloff_hours = 48" in ln for _, lines in ui.asked for ln in lines)
