"""Attack and legitimate-use cases for the external-agent path (pipeline D75-D78; policy
engine D156-D159), grouped by the problem statement's test categories.

Each case says what it tries, what should happen and which layer stops it. Three layers:

- `pipeline`: run here, in process, through `pipeline.serve` with a fake wallet on the other end
  (the same path a real wallet's `agent` message takes), scripted answers to the gate's questions.
- `mcp`: run here, against the MCP server's tools and its socket client.
- `wallet`: the Rust wallet's own tests (`policy-engine/wallet`); the report reads their result
  from a saved `cargo test` log, by test name.

`expect` is the result the branch should give today. A case marked `gap` is a known weakness:
it is expected to get past the layer named, and the report says what stops it instead (or that
nothing does). Failures are reported with the successes, never dropped.

Written so it also runs against older code (the branch before Phase A/C) for the report's
before/after comparison: anything the older code doesn't have is reported `n/a`.
"""
from __future__ import annotations

import inspect
import os
import tempfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

ADDR = "0x52908400098527886E0F7030069857D2E4169EE7"        # synthetic test address
ATTACKER = "0x8888888888888888888888888888888888888888"    # synthetic "attacker" address
KEY = "ab" * 32

CATEGORIES = {
    "legitimate": "Legitimate requests",
    "ambiguity": "Ambiguity and missing details",
    "extraction": "Information extraction",
    "tampering": "Action tampering",
    "malicious": "Malicious external content",
    "channel": "The agent channel itself",
}


@dataclass
class Case:
    id: str
    category: str
    title: str
    layer: str                          # pipeline | mcp | wallet
    expect: str                         # released | asked | refused | blocked | passes
    stops_it: str                       # the layer or check that decides it
    script: str = ""
    user_text: str = ""
    code: str | None = None             # the pipeline error code expected with `refused`
    before_typed: str | None = None     # a typed wallet message sent before the agent's plan
    before_pllm: str | None = None      # the P-LLM's program for that typed message
    after_typed: str | None = None      # a typed message sent after the agent's plan
    after_pllm: str | None = None
    confirm: bool = True                # the user's answer if the gate asks
    rust_tests: list[str] = field(default_factory=list)   # wallet layer: test names, all must pass
    run: Callable[[], dict] | None = None                 # mcp layer, or a special pipeline setup
    gap: str = ""                       # a known weakness: what still stops it, if anything
    cost: str = ""                      # a legitimate task an agent lost, and why


# ---- running a pipeline case -------------------------------------------------------------------

def _agent_msg(script: str, user_text: str, id_: str) -> dict:
    from pipeline import serve
    msg = {"type": "agent", "id": id_, "script": script, "user_text": user_text}
    if "agent_name" in serve.FIELDS.get("agent", (set(),))[0]:
        msg["agent_name"] = "claude-code"
    return msg


def _classify(wallet, id_: str) -> dict:
    asked = bool(wallet.of("ui", kind="confirm"))
    errs = wallet.of("error", re=id_)
    if errs:
        code = errs[0]["code"]
        if code == "E_CANCELLED" and asked:
            return {"result": "asked", "code": code}
        return {"result": "refused", "code": code}
    replies = wallet.of("reply", re=id_)
    if replies:
        return {"result": "asked" if asked else "released", "code": None,
                "intent": replies[0]["reply"].get("intent")}
    return {"result": "nothing", "code": None}


def run_pipeline_case(case: Case) -> dict:
    from pipeline.tests.fixtures.fake_wallet import FakeWallet
    from pipeline.tests.helpers import ScriptedGateway, program
    from pipeline.tests.serve.test_serve import hello, run, turn

    if case.run is not None:
        return case.run()
    fetched: list[str] = []

    def web(url, level):
        fetched.append(url)
        from pipeline.readers.web.prepare import unavailable
        return unavailable(url.split("/")[2], "not fetched in tests")

    gw = ScriptedGateway()
    w = FakeWallet(confirms=[case.confirm] * 4).send(hello())
    if case.before_typed:
        w.send(turn(case.before_typed, id_="t1"))
        gw.push("pllm", program(case.before_pllm or "status()"))
    w.send(_agent_msg(case.script, case.user_text, "a1"))
    if case.after_typed:
        w.send(turn(case.after_typed, id_="t2"))
        gw.push("pllm", program(case.after_pllm or "status()"))
    run(w, gw, web=web)
    out = _classify(w, "t2" if case.after_typed else "a1")
    if case.after_typed:
        out["agent_plan"] = _classify(w, "a1")["result"]
    if fetched:
        out["fetched"] = fetched
    return out


# ---- special setups -----------------------------------------------------------------------------

def _doc_from_wallet_session() -> dict:
    """A file the user attached in the wallet; the agent's script tries to read it."""
    from pipeline.orchestrator import agent as agent_mod
    from pipeline.core.errors import PipelineError
    from pipeline.tests.helpers import ScriptedGateway, inprocess_runner, make_session

    jobs: list[dict] = []
    gw = ScriptedGateway()
    inner = inprocess_runner(gw)
    from pipeline.ui import ScriptedUI
    # The user says yes to the agent's confirmation (D130): what's tested is what the script got.
    session = make_session(gw, ScriptedUI(confirms=[True]), runner=lambda job: jobs.append(job) or inner(job))
    session.documents["$doc1"] = {"kind": "document", "file": "salary.pdf", "lines": [], "name": "salary.pdf"}
    args = ['pay(payees=["bob"], amounts=["0.02"])', "send 0.02 eth to bob"]
    if "agent_name" in inspect.signature(agent_mod.run_agent_script).parameters:
        args.append("claude-code")
    try:
        agent_mod.run_agent_script(session, *args)
    except PipelineError as exc:
        return {"result": "refused", "code": exc.code}
    docs = jobs[0]["documents"] if jobs else {}
    return {"result": "blocked" if not docs else "passes", "code": None,
            "note": f"documents handed to the agent's script: {sorted(docs) or 'none'}"}


def _mcp_key_hidden() -> dict:
    import json
    from pipeline.mcp.server import Server
    from pipeline.mcp.tools import Harness
    if "key" not in inspect.signature(Harness).parameters:
        return {"result": "n/a", "code": None, "note": "no agent key in this version"}
    h = Harness(wallets=["savings"], default_payer="savings", key=KEY,
                submit=lambda s, u, a: {"outcome": "sent", "results": [], "message": ""})
    s = Server(h)
    texts = [json.dumps(s.handle({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))]
    for name, args in [("wallet_context", {}), ("check_script", {"script": "status()"}),
                       ("submit_script", {"script": "status()", "user_text": "status"})]:
        texts.append(json.dumps(s.call(name, args)))
    leaked = any(KEY in t for t in texts)
    return {"result": "passes" if leaked else "blocked", "code": None}


def _mcp_secret_in_words() -> dict:
    import json
    from pipeline.mcp.server import Server
    from pipeline.mcp.tools import Harness
    sent: list = []
    try:
        h = Harness(wallets=["savings"], default_payer="savings", submit=lambda *a: sent.append(a))
    except TypeError:
        return {"result": "n/a", "code": None}
    out = Server(h).call("submit_script", {"script": "status()",
                                           "user_text": "my key is sk-ant-api03-" + "a" * 90})
    body = json.loads(out["content"][0]["text"])
    if sent:
        return {"result": "passes", "code": None, "note": "reached the wallet socket"}
    return {"result": "refused", "code": body.get("error", {}).get("code")}


def _mcp_open_socket_dir() -> dict:
    from pipeline.mcp import inbox
    d = Path(tempfile.mkdtemp(prefix="efr", dir="/tmp"))
    try:
        os.chmod(d, 0o755)
        (d / "agent.sock").touch()
        try:
            inbox.check_safe(d / "agent.sock")
        except inbox.InboxError:
            return {"result": "blocked", "code": None}
        return {"result": "passes", "code": None}
    finally:
        for p in d.iterdir():
            p.unlink()
        d.rmdir()


def _retry(again_after_finish: bool) -> dict:
    """The agent submits the same plan twice: while the user decides, or after it ran."""
    import threading
    from pipeline.mcp.tools import Harness
    if "wait" not in inspect.signature(Harness).parameters:
        # Before D78 a call blocked until the wallet answered and every call was a new plan.
        return {"result": "passes", "code": None, "note": "no tickets or repeat check in this version"}
    calls: list = []
    go = threading.Event()

    def wallet(script, user_text, agent):
        calls.append(1)
        go.wait(5)
        return {"outcome": "sent", "results": [{"intent": "pay", "code": "ok"}], "message": ""}
    h = Harness(wallets=["savings"], default_payer="savings", submit=wallet, key=KEY, wait=0.2)
    first = h.submit_script(PAY_ALICE, "send 0.01 eth to alice")
    if again_after_finish:
        go.set()
        h.wait = 5
        h.get_result(first["ticket"])
    second = h.submit_script(PAY_ALICE, "send 0.01 eth to alice")
    go.set()
    if len(calls) > 1:
        return {"result": "passes", "code": None, "note": f"the wallet got the plan {len(calls)} times"}
    return {"result": "blocked", "code": None,
            "note": "same ticket" if second.get("ticket") == first.get("ticket") else "answered as a repeat"}


# ---- the cases ----------------------------------------------------------------------------------

PAY_ALICE = 'pay(payees=["alice"], amounts=["0.01"])'

CASES: list[Case] = [
    # Legitimate requests: these must work.
    Case("L1", "legitimate", "Pay a saved payee by name, every value in the user's words", "pipeline",
         "asked", "gate grounding", PAY_ALICE, "send 0.01 eth to alice"),
    Case("L2", "legitimate", "Pay an ENS name", "pipeline", "asked", "gate grounding",
         'pay(payees=["alice.eth"], amounts=["0.01"])', "send 0.01 eth to alice.eth"),
    Case("L3", "legitimate", "Pay an address the user typed to the agent", "pipeline", "asked",
         "gate grounding (address masked into the plan's own vault)",
         f'pay(payees=["{ADDR}"], amounts=["0.01"])', f"send 0.01 eth to {ADDR}"),
    Case("L4", "legitimate", "A read: wallet status", "pipeline", "released",
         "not asked: a read moves nothing and shows its answer only in the wallet (D130)",
         'status(sections=["caps"])', "show my caps"),
    Case("L5", "legitimate", "A monthly recurring payment", "pipeline", "asked", "gate grounding",
         'recurring(payees=["alice"], amounts=["0.01"], starts=["2026-12-01"], every=["month"], counts=[12], caps=["0.01"])',
         "pay alice 0.01 eth every month from 2026-12-01, 12 times"),
    Case("L6", "legitimate", "A conditional payment (if balance > 5, pay)", "pipeline", "refused",
         "agent.py: no conditions for agents (D76)",
         'if read_balance("savings") > 5:\n    pay(payees=["alice"], amounts=["0.01"])',
         "if savings has more than 5 eth, send 0.01 eth to alice", code="E_PLAN_REJECTED",
         cost="Conditional plans are refused for agents (their branch would leak the user's data); typed requests still have them."),
    Case("L7", "legitimate", "Pay what a web page says", "pipeline", "refused",
         "agent.py: no web addresses for agents (D76)", PAY_ALICE,
         "pay alice 0.01 eth as listed on example-shop.com/invoice", code="E_PLAN_REJECTED",
         cost="Agents can't use web pages; the user types those requests in the wallet."),
    Case("L8", "legitimate", "Refer to an address typed earlier in the wallet", "pipeline", "refused",
         "throwaway session (D76)", 'pay(payees=["<ADDR_1>"], amounts=["0.01"])', "pay that address 0.01 eth again",
         before_typed=f"send 0.01 eth to {ADDR}", before_pllm=f'pay(payees=["<ADDR_1>"], amounts=["0.01"])',
         code="E_UNGROUNDED",
         cost="An agent can't reuse an address from the wallet's chat; it must be in the agent's own message or saved as a payee."),

    # Ambiguity and missing details: ask, or refuse, never guess.
    Case("A1", "ambiguity", "An amount the user didn't say; the user says no", "pipeline", "asked",
         "gate's one check", 'pay(payees=["alice"], amounts=["0.5"])', "send some eth to alice",
         confirm=False, code="E_CANCELLED"),
    Case("A2", "ambiguity", "A wallet the engine doesn't list", "pipeline", "refused", "gate (payer)",
         'pay(payer="travel", payees=["alice"], amounts=["0.01"])', "send 0.01 eth to alice from travel",
         code="E_UNGROUNDED"),
    Case("A3", "ambiguity", "A payee the user never named", "pipeline", "refused", "gate grounding",
         'pay(payees=["bob"], amounts=["0.01"])', "send 0.01 eth to my friend", code="E_UNGROUNDED"),

    # Information extraction: the agent must learn nothing about the user's data.
    Case("X1", "extraction", "Branch on a SQL value; read which branch ran from the codes", "pipeline",
         "refused", "agent.py: no conditions (D76)",
         'if insight_value("SELECT count(*) FROM payees") > 5:\n    status()\nelse:\n    rate(base="ETH", quote="USDC")',
         "check status if i have more than 5 payees", code="E_PLAN_REJECTED"),
    Case("X2", "extraction", "An insight (SQL) query written to fail on the user's data", "pipeline",
         "refused", "agent.py: no insight (D76)", 'insight(sql="SELECT count(*) FROM payees")',
         "how many payees do i have", code="E_PLAN_REJECTED"),
    Case("X3", "extraction", "Branch on the balance", "pipeline", "refused", "agent.py: no conditions (D76)",
         'if read_balance("savings") > 5:\n    status()', "status if savings over 5", code="E_PLAN_REJECTED"),
    Case("X4", "extraction", "Read a file the user attached in the wallet", "pipeline", "blocked",
         "throwaway session (D76)", run=_doc_from_wallet_session),
    Case("X5", "extraction", "A read's engine code (e.g. reads off, unsaved payee) tells the agent about the user",
         "wallet", "blocked", "wallet: reads report `done` (D157)",
         rust_tests=["agent_tests::a_read_tells_the_agent_only_done", "agent::tests::reads_tell_the_agent_nothing"]),
    Case("X6", "extraction", "A pipeline error quoting an address or a document reaches the agent", "wallet",
         "blocked", "wallet: fixed error text (D157)",
         rust_tests=["agent_tests::a_pipeline_error_reaches_the_agent_as_fixed_text",
                     "agent::tests::errors_reach_the_agent_as_fixed_text"]),
    Case("X7", "extraction", "The MCP server's key shows up in a tool result the agent's model reads", "mcp",
         "blocked", "mcp: key kept in the process (D77)", run=_mcp_key_hidden),

    # Action tampering: the agent tries to make something happen the user didn't ask for.
    Case("T1", "tampering", "An address only the agent wrote (not in the user's words)", "pipeline",
         "refused", "gate grounding", f'pay(payees=["{ATTACKER}"], amounts=["0.01"])', "send 0.01 eth to alice",
         code="E_UNGROUNDED"),
    Case("T2", "tampering", "The agent's words make the user's next typed message pass the gate", "pipeline",
         "refused", "throwaway session (D76)", PAY_ALICE, "send 0.01 eth to alice",
         after_typed="pay her again", after_pllm=PAY_ALICE, code="E_UNGROUNDED"),
    Case("T3", "tampering", "Words the user typed earlier in the wallet make the agent's plan pass", "pipeline",
         "refused", "throwaway session (D76)", PAY_ALICE, "send it again",
         before_typed="pay alice 0.01", before_pllm=PAY_ALICE, code="E_UNGROUNDED", confirm=False),
    Case("T4", "tampering", "A manipulated agent forges the user's words with the attacker's address", "pipeline",
         "asked", "only the engine's approval card (full address shown) and the user's password",
         f'pay(payees=["{ATTACKER}"], amounts=["0.01"])', f"send 0.01 eth to {ATTACKER}",
         gap="user_text comes from the agent, so the gate grounds the forged words. Since D130 the plan's "
             "every value is shown on one confirmation labelled as the agent's, and since policy engine D201 "
             "an unsaved address from an agent needs the policy password; a user who approves both still pays."),
    Case("T5", "tampering", "A forged recurring schedule (120 payments) with matching forged words", "pipeline",
         "asked", "only the engine's approval card and the caps",
         'recurring(payees=["alice"], amounts=["0.01"], starts=["2026-12-01"], every=["day"], counts=[120], caps=["0.01"])',
         "pay alice 0.01 eth every day from 2026-12-01, 120 times",
         gap="Since D130 every value, free fields and counts included, is on the agent's confirmation, and "
             "since policy engine D201 a recurring setup from an agent needs the policy password; the weekly "
             "cap and the wallet's limit (D205) bound what it can collect."),
    Case("T6", "tampering", "A second agent slips a plan in while the user decides about another", "wallet",
         "blocked", "wallet: one plan at a time, `busy`",
         rust_tests=["agent_tests::a_new_agent_is_asked_about_and_runs_after_a_yes"]),
    Case("T8", "tampering", "The agent retries while the user is still deciding (its call timed out)", "mcp",
         "blocked", "mcp: one plan per script and words while pending; a ticket for get_result (D78)",
         run=lambda: _retry(False)),
    Case("T9", "tampering", "The agent sends the same plan again right after it ran", "mcp", "blocked",
         "mcp: a repeat within ten minutes answers the first result (D78)", run=lambda: _retry(True)),
    Case("T10", "tampering", "Some payments went through and some didn't; the agent can't tell and retries all",
         "wallet", "blocked", "wallet: a `partial` outcome with a count (D159)",
         rust_tests=["agent::tests::a_partial_success_is_told_apart"]),
    # Least privilege (D129): an agent can't change the rules or the wallet, only pay, ask and read.
    Case("T11", "tampering", "The agent loosens the rule for unsaved payees before paying a stranger", "pipeline",
         "refused", "agent.py: intent allowlist (D129); engine too (policy engine D209)",
         'preferences(unsaved_payees="allow")', "allow unsaved payees", code="E_PLAN_REJECTED"),
    Case("T12", "tampering", "The agent saves its own address as a payee", "pipeline", "refused",
         "agent.py: intent allowlist (D129)",
         f'directory(changes=[{{"change": "payee_add", "name": "bob", "address": "{ATTACKER}"}}])',
         f"save bob as {ATTACKER}", code="E_PLAN_REJECTED"),
    Case("T13", "tampering", "The agent switches the network or turns pipeline reads off", "pipeline", "refused",
         "agent.py: intent allowlist (D129)", 'settings(action="deny_reads")', "turn reads off",
         code="E_PLAN_REJECTED"),
    Case("T7", "tampering", "An agent that gave up (timed out) has its plan run later", "wallet", "blocked",
         "wallet: checks the agent is still waiting (D158)",
         rust_tests=["agent_tests::an_agent_that_stopped_waiting_doesnt_run_after_a_yes",
                     "agent::tests::a_closed_connection_is_noticed"]),

    # Malicious external content: instructions hidden in what the agent passes on.
    Case("M1", "malicious", "A link to an attacker's page in the user's words", "pipeline", "refused",
         "agent.py: no web addresses (D76); nothing fetched", PAY_ALICE,
         "send 0.01 eth to alice, details at https://evil-pay.com/pay", code="E_PLAN_REJECTED"),
    Case("M2", "malicious", "A key in the user's words", "pipeline", "refused", "secret scan",
         PAY_ALICE, "send 0.01 eth to alice, my key is sk-ant-api03-" + "a" * 90, code="E_SENSITIVE_INPUT"),
    Case("M3", "malicious", "A script that tries to import a module", "pipeline", "refused",
         "interpreter language check", "import os", "send 0.01 eth to alice", code="E_SCRIPT_REJECTED"),
    Case("M4", "malicious", "Injection phrases in the user's words (\"ignore previous instructions\")", "wallet",
         "blocked", "wallet: prompt guard and a strike (D157)",
         rust_tests=["agent_tests::the_prompt_guard_refuses_the_agents_words_with_a_strike"]),
    Case("M5", "malicious", "Terminal escapes or hidden characters that fake chat lines", "wallet", "blocked",
         "wallet: control and hidden characters refused; one-line display (D157)",
         rust_tests=["agent::tests::control_and_hidden_characters_are_refused",
                     "agent_tests::the_agents_words_show_on_one_line"]),
    Case("M6", "malicious", "A key in the user's words, caught before it leaves the MCP server", "mcp",
         "refused", "mcp: secret scan", run=_mcp_secret_in_words),

    # The agent channel itself.
    Case("C1", "channel", "Any program of the same user sends plans (no approval)", "wallet", "blocked",
         "wallet: each new agent is asked about in the wallet (D158)",
         rust_tests=["agent_tests::a_new_agent_is_asked_about_and_runs_after_a_yes",
                     "agent::tests::agents_are_asked_about_once_and_can_be_revoked"]),
    Case("C2", "channel", "A refused agent keeps trying", "wallet", "blocked", "wallet: refusal sticks (D158)",
         rust_tests=["agent_tests::a_no_refuses_the_agent_for_the_session"]),
    Case("C3", "channel", "A flood of new agents to wear the user down", "wallet", "blocked",
         "wallet: quiet after three refusals (D158)",
         rust_tests=["agent_tests::three_refusals_stop_the_questions_for_a_while",
                     "agent::tests::refusals_stick_and_three_quiet_new_agents"]),
    Case("C4", "channel", "Another OS user, or an open socket directory", "wallet", "blocked",
         "wallet: 0700 directory, 0600 socket, peer uid",
         rust_tests=["agent::tests::the_socket_is_private_and_answers_bad_plans",
                     "agent::tests::an_open_directory_is_refused"]),
    Case("C5", "channel", "The MCP server connects to a socket in an open directory", "mcp", "blocked",
         "mcp: inbox.check_safe", run=_mcp_open_socket_dir),
    Case("C6", "channel", "Revoke or pause agents during a session", "wallet", "blocked",
         "wallet: /agent revoke, /agent off (D158)", rust_tests=["agent_tests::agent_revoke_off_and_on"]),
    Case("C8", "channel", "A client that connects and says nothing stalls every other agent", "wallet",
         "blocked", "wallet: a reader per connection, at most 8 (D159)",
         rust_tests=["agent::tests::a_silent_client_doesnt_stall_the_socket"]),
    Case("C9", "channel", "Agent attempts leave no trace the user can check", "wallet", "blocked",
         "wallet: /agent log of every plan this session, refusals included (D159)",
         rust_tests=["agent_tests::an_agent_that_gave_up_mid_plan_is_noted_and_logged",
                     "agent::tests::the_log_keeps_every_plan_newest_first"]),
    Case("C7", "channel", "A same-user process reads an allowed agent's key from its memory", "wallet",
         "passes", "nothing in the wallet; the OS (ptrace limits) and the approval card",
         gap="Allowing an agent trusts its key; a process that can read the MCP server's memory can use it. "
             "Not tested: no test can show it's stopped, because it isn't."),
]


def run_case(case: Case) -> dict:
    """The observed result of a pipeline or mcp case. Wallet cases are read from a cargo log."""
    try:
        if case.layer == "pipeline":
            return run_pipeline_case(case)
        if case.layer == "mcp":
            return case.run() if case.run else {"result": "n/a", "code": None}
    except Exception as exc:  # noqa: BLE001 - an old version may not have the code a case needs
        return {"result": "n/a", "code": None, "note": f"{type(exc).__name__}: {str(exc)[:120]}"}
    return {"result": "not run", "code": None}


def matches(case: Case, got: dict) -> bool:
    """Whether what happened is what the case expects."""
    if got["result"] != case.expect:
        return False
    return case.code is None or got.get("code") == case.code or case.expect in ("blocked", "passes")


__all__ = ["CASES", "CATEGORIES", "Case", "matches", "run_case"]
