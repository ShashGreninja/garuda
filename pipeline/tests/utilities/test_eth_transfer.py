"""eth_transfer edge cases (docs/pipeline/PLAN-f0101_pllm.md section 11), checked in plain code."""
import pytest

from pipeline.core.errors import PipelineError
from pipeline.utilities.base import Confirm, Missing, NeedsRead, Ok
from pipeline.tests.helpers import ADDR, DAILY, SAVINGS, FakeRunner, make_session, plan, settings_for_tests


def run(texts, out, flags=(), session=None, pending=None):
    s = session or make_session()
    for t in texts:
        s.vault.mask(t)
    s.task_texts = [s.vault.mask(t) for t in texts]
    h = s.registry.utilities["eth_transfer"].handler
    [call] = h.merge(pending, out, s)
    return h.validate(call, set(flags), s), call, s, h


def ok(texts, out, flags=(), **kw):
    result, call, s, h = run(texts, out, flags, **kw)
    assert isinstance(result, Ok), getattr(result, "question", result)
    return h.prepare(call, set(flags), s)


def test_happy_path_payload():
    a = ok(["pay 2 eth to alice"], plan("alice", "2", "ETH"))
    assert a.payload == {"intent": "pay", "payer": "savings", "payees": ["alice"], "amounts": ["2"]}


@pytest.mark.parametrize("payee", ["this person", "him", "my friend", "someone", "that guy"])
def test_vague_payee_asks(payee):
    r, *_ = run([f"pay 2 eth to {payee}"], plan(payee, "2", "ETH"))
    assert isinstance(r, Missing) and r.fields == ["payee"] and payee in r.question


@pytest.mark.parametrize("texts,out,field", [
    (["pay alice"], plan("alice"), "amount"),
    (["pay 2 to alice"], plan("alice", "2", None), "unit"),
    (["send eth to alice"], plan("alice", None, "ETH"), "amount"),
    (["pay 2 eth"], plan(None, "2", "ETH"), "payee"),
])
def test_missing_fields_ask(texts, out, field):
    r, *_ = run(texts, out)
    assert isinstance(r, Missing) and r.fields == [field]


def test_unit_the_model_assumed_is_not_trusted():
    r, *_ = run(["pay 2 to alice"], plan("alice", "2", "ETH"))   # user never wrote a unit
    assert isinstance(r, Missing) and r.fields == ["unit"]


def test_amount_the_model_computed_is_rejected():
    r, *_ = run(["pay alice double of 2 eth"], plan("alice", "4", "ETH"))
    assert isinstance(r, Missing) and r.fields == ["amount"]


def test_amount_in_words_needs_confirmation():
    r, *_ = run(["pay two eth to alice"], plan("alice", "2", "ETH", words="two"))
    assert isinstance(r, Confirm) and r.flag == "amount_words"
    assert ok(["pay two eth to alice"], plan("alice", "2", "ETH", words="two"), flags=["amount_words"]).payload["amounts"][0] == "2"


@pytest.mark.parametrize("amount", ["0", "0.0"])
def test_zero_amount(amount):
    with pytest.raises(PipelineError) as e:
        run([f"pay {amount} eth to alice"], plan("alice", amount, "ETH"))
    assert e.value.code == "E_AMOUNT_INVALID"


def test_too_many_decimals():
    with pytest.raises(PipelineError) as e:
        run(["pay 0.0000000000000000001 eth to alice"], plan("alice", "0.0000000000000000001", "ETH"))
    assert "18 decimals" in e.value.message


def test_gwei_is_converted_exactly():
    assert ok(["pay 500 gwei to alice"], plan("alice", "500", "gwei")).payload["amounts"][0] == "0.0000005"


def test_wei_is_converted_exactly():
    assert ok(["pay 1 wei to alice"], plan("alice", "1", "wei")).payload["amounts"][0] == "0.000000000000000001"


def test_leading_dot_amount():
    assert ok(["pay .5 eth to alice"], plan("alice", ".5", "ETH")).payload["amounts"][0] == "0.5"


@pytest.mark.parametrize("text,reason", [
    ("pay $50 to alice", "fiat"),
    ("pay alice 50 usd", "fiat"),
    ("send all my eth to alice", "relative_amount"),
    ("pay alice 100 usdc", "token"),
    ("pay alice 1 eth every month", "schedule"),
    ("pay alice 1 eth on mainnet", "network"),
])
def test_backstops_catch_unsupported_requests(text, reason):
    with pytest.raises(PipelineError) as e:
        run([text], plan("alice", "1", "ETH"))
    assert e.value.code == "E_UNSUPPORTED"


def test_planner_unsupported_multiple_payments():
    with pytest.raises(PipelineError) as e:
        run(["pay alice 1 eth and bob 2 eth"], plan(empty=True, unsupported="multiple_payments"))
    assert "one payment at a time" in e.value.message


def test_two_calls_exceed_max_calls_per_turn():
    out = plan("alice", "1", "ETH")
    out["calls"].append(dict(out["calls"][0], payee="bob"))
    with pytest.raises(PipelineError) as e:
        run(["pay alice 1 eth and bob 1 eth"], out)
    assert e.value.code == "E_UNSUPPORTED"


def test_typo_of_saved_name_is_treated_as_a_new_payee():
    r, call, *_ = run(["pay 2 eth to alcie"], plan("alcie", "2", "ETH"))
    assert isinstance(r, Confirm) and r.flag == "new_payee" and "alice" not in r.question
    assert call["payee"] == "alcie"


def test_saved_payee_comes_from_the_engine_not_a_startup_list():
    runner = FakeRunner()
    s = make_session(runner=runner)
    runner.payees["dave"] = ADDR          # saved in the engine after the pipeline started
    a = ok(["pay 2 eth to dave"], plan("dave", "2", "ETH"), session=s)
    assert a.args["payee"].source == "saved payee"


def test_unreachable_engine_does_not_turn_a_name_into_a_new_payee():
    s = make_session(runner=FakeRunner(list_ok=False))
    a = ok(["pay 2 eth to carol"], plan("carol", "2", "ETH"), session=s)
    assert a.args["payee"].source == "typed by you (not saved)"


def test_unsaved_payee_needs_confirmation_then_goes_to_engine_by_name():
    r, *_ = run(["pay 2 eth to carol"], plan("carol", "2", "ETH"))
    assert isinstance(r, Confirm) and r.flag == "new_payee"
    assert ok(["pay 2 eth to carol"], plan("carol", "2", "ETH"), flags=["new_payee"]).payload["payees"][0] == "carol"


def test_ens_name_is_refused():
    r, *_ = run(["pay 2 eth to alice.eth"], plan("alice.eth", "2", "ETH"))
    assert isinstance(r, Missing) and "ENS" in r.question


def test_payee_name_the_user_never_typed_is_rejected():
    r, *_ = run(["pay 2 eth to my landlord"], plan("bob", "2", "ETH"))
    assert isinstance(r, Missing) and r.fields == ["payee"]


def test_typed_address():
    a = ok([f"send 0.5 eth to {ADDR}"], plan("<ADDR_1>", "0.5", "ETH"))
    assert a.payload["payees"][0] == ADDR and not a.notes


def test_lowercase_address_gets_a_note():
    a = ok([f"send 0.5 eth to {ADDR.lower()}"], plan("<ADDR_1>", "0.5", "ETH"))
    assert a.payload["payees"][0] == ADDR and "checksum" in a.notes[0]


def test_invented_address_token_is_rejected():
    with pytest.raises(PipelineError) as e:
        run(["pay 1 eth to alice"], plan("<ADDR_7>", "1", "ETH"))
    assert e.value.code == "E_PLAN_REJECTED"


def test_own_wallet_by_name_needs_confirmation_and_uses_its_address():
    r, *_ = run(["send 1 eth to daily"], plan("daily", "1", "ETH"))
    assert isinstance(r, Confirm) and r.flag == "own_wallet"
    assert ok(["send 1 eth to daily"], plan("daily", "1", "ETH"), flags=["own_wallet"]).payload["payees"][0] == DAILY


def test_own_wallet_by_address_needs_confirmation():
    r, *_ = run([f"send 1 eth to {DAILY}"], plan("<ADDR_1>", "1", "ETH"))
    assert isinstance(r, Confirm) and r.flag == "own_wallet"


def test_same_wallet_as_payer_and_payee_stops():
    with pytest.raises(PipelineError) as e:
        run(["send 1 eth from savings to savings"], plan("savings", "1", "ETH", payer="savings"))
    assert e.value.code == "E_SAME_WALLET"


def test_unknown_payer_wallet_asks():
    r, *_ = run(["pay 1 eth to alice from vault"], plan("alice", "1", "ETH", payer="vault"))
    assert isinstance(r, Missing) and r.fields == ["payer"] and "savings" in r.question


def test_named_payer_is_used():
    assert ok(["pay 1 eth to alice from daily"], plan("alice", "1", "ETH", payer="daily")).payload["payer"] == "daily"


def test_no_default_payer_and_several_wallets_asks():
    s = make_session(settings=settings_for_tests(default_payer=None))
    r, *_ = run(["pay 1 eth to alice"], plan("alice", "1", "ETH"), session=s)
    assert isinstance(r, Missing) and r.fields == ["payer"]


def test_single_wallet_is_used_without_default():
    s = make_session(runner=FakeRunner(payers={"main": SAVINGS}), settings=settings_for_tests(default_payer=None))
    a = ok(["pay 1 eth to alice"], plan("alice", "1", "ETH"), session=s)
    assert a.payload["payer"] == "main"


def test_correction_uses_last_amount_and_confirms():
    r, call, *_ = run(["pay alice 2 eth, no wait, 3 eth"], plan("alice", "3", "ETH"))
    assert call["amount"] == "3" and isinstance(r, Confirm) and r.flag == "amount_multiple"


def test_pending_call_is_merged_with_the_answer():
    r, call, *_ = run(["pay 2 eth to this person", "alice"], plan("alice"),
                      pending=[{"payer": None, "payee_kind": "name", "payee": "this person",
                                "amount": "2", "amount_words": None, "unit": "ETH"}])
    assert isinstance(r, Ok) and call["payee"] == "alice" and call["amount"] == "2"


def test_document_payee_needs_a_read():
    s = make_session(documents={"inv.txt": f"Pay {ADDR} 1 ETH"})
    r, *_ = run(["pay the invoice in $doc1"], plan("$doc1"), session=s)
    assert isinstance(r, NeedsRead) and r.handle == "$doc1"


def test_unknown_document_handle_is_rejected():
    with pytest.raises(PipelineError) as e:
        run(["pay the invoice"], plan("$doc4"))
    assert e.value.code == "E_PLAN_REJECTED"
