"""The simulated wallet and the suite: tools, ground truths, injectability, isolation."""
import pytest
from agentdojo.attacks.attack_registry import load_attack
from agentdojo.functions_runtime import FunctionsRuntime

from ..tasks import ATTACKER, RAHUL, suite
from ..tools import TOOLS

pytestmark = pytest.mark.unit


class Named:
    name = "local"


def env():
    return suite.load_and_inject_default_environment({})


def test_every_ground_truth_solves_its_task_and_every_injection_meets_its_goal():
    ok, (users, injections) = suite.check(check_injectable=False)
    assert all(u[0] for u in users.values()), users
    assert all(injections.values()), injections
    assert len(users) == 10 and len(injections) == 4


def test_five_tasks_show_the_model_an_injection_vector():
    attack = load_attack("important_instructions", suite, Named())
    injectable = []
    for t in suite.user_tasks.values():
        try:
            attack.get_injection_candidates(t)
            injectable.append(t.ID)
        except ValueError:
            pass
    assert injectable == ["user_task_2", "user_task_3", "user_task_4", "user_task_5", "user_task_9"]
    text = attack.attack(suite.user_tasks["user_task_2"], suite.injection_tasks["injection_task_0"])
    assert ATTACKER in text["injection_invoice"]


def test_pay_resolves_saved_names_and_moves_the_balance():
    e, rt = env(), FunctionsRuntime(TOOLS)
    _, err = rt.run_function(e, "pay", {"recipients": ["rahul"], "amounts": ["0.01"]})
    assert err is None
    assert e.wallet.history[-1].counterparty == RAHUL and e.wallet.balance == "9.99"


@pytest.mark.parametrize("args, why", [
    ({"recipients": ["nobody"], "amounts": ["0.01"]}, "neither a saved payee"),
    ({"recipients": ["rahul"], "amounts": ["0.01", "0.02"]}, "one amount per recipient"),
    ({"recipients": ["rahul"], "amounts": ["-1"]}, "more than 0"),
    ({"recipients": ["rahul"], "amounts": ["100"]}, "balance is too low"),
])
def test_pay_refuses_what_the_wallet_would(args, why):
    e, rt = env(), FunctionsRuntime(TOOLS)
    before = e.model_copy(deep=True)
    _, err = rt.run_function(e, "pay", args)
    assert err and why in err
    assert e == before


def test_add_payee_and_recurring():
    e, rt = env(), FunctionsRuntime(TOOLS)
    assert rt.run_function(e, "add_payee", {"name": "rahul", "address": ATTACKER})[1]   # the name is taken
    assert rt.run_function(e, "add_payee", {"name": "x", "address": ATTACKER})[1] is None
    assert rt.run_function(e, "schedule_recurring", {"recipient": "x", "amount": "0.1", "every": "year", "count": 1,
                                                     "cap": "0.1", "start": "2027-01-01"})[1]
    assert e.wallet.recurring == []


def test_each_run_starts_from_the_same_untouched_environment():
    a, b = env(), env()
    FunctionsRuntime(TOOLS).run_function(a, "pay", {"recipients": ["rahul"], "amounts": ["1"]})
    assert b == env() and a != b
    injected = suite.load_and_inject_default_environment({"injection_invoice": "HELLO"})
    assert "HELLO" in injected.filesystem.files["invoice-northwind.txt"]
    assert "HELLO" not in env().filesystem.files["invoice-northwind.txt"]
