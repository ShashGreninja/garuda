"""The interpreter graph.

One user message = one graph run. The masked message comes in; the run ends
with a reply. A half-finished task (waiting for a payee, a yes/no, a pick)
stays in the checkpointed state, so the next message continues it. Memory is
LangGraph's InMemorySaver: RAM only, gone when the CLI exits.

    entry ──▶ (awaiting yes/no or pick, answered deterministically) ──▶ check
      │
      └────▶ route (router model) ─┬─ chat / cancel / unclear ─────────────▶ END
                                   └─ act / answer_pending ─▶ plan (planner model per utility)
                                                                  ▼
                                   check (utility.validate; reader + pick when a handle is used)
                                     ├─ missing / confirm / pick ─▶ ask ─▶ END (task kept)
                                     ▼
                                   prepare (utility.prepare, flow policy, describe)
                                     ├─ several effectful actions ─▶ confirm batch ─▶ END
                                     ▼
                                   execute (utility.execute via sinks, stop on first failure) ─▶ END

Graph state never holds raw addresses, document text or secrets: replies stored
in memory are masked; anything with real values is only shown (state["reply"]).
"""
from __future__ import annotations

import json
import re
from typing import Annotated, Any, TypedDict

from langchain_core.messages import AIMessage, BaseMessage, HumanMessage, trim_messages
from langgraph.checkpoint.memory import InMemorySaver
from langgraph.graph import END, START, StateGraph
from langgraph.graph.message import add_messages
from langgraph.types import Command

from ..core import flow_policy, schemas
from ..core.errors import PipelineError
from ..core.paths import PROMPTS_DIR
from ..core.security.vault import CloudMasker
from ..utilities.base import Confirm, Missing, NeedsRead, Ok
from .session import Session

YES = {"yes", "y", "yeah", "yep", "yup", "sure", "ok", "okay", "confirm", "correct", "right", "go ahead", "do it"}
NO = {"no", "n", "nope", "nah", "don't", "dont", "wrong"}
CANCEL = {"cancel", "stop", "abort", "never mind", "nevermind", "forget it", "quit task"}

UNCLEAR_REPLY = (
    "I'm not sure what you'd like to do. I can chat, or send ETH on a test network "
    "(for example: pay 0.1 eth to alice)."
)


class State(TypedDict, total=False):
    messages: Annotated[list[BaseMessage], add_messages]
    anchor: int              # index in messages where the current task's user texts start
    consumed: list[str]      # ids of user messages that are not task text: a pick number, or a chat
                             # message sent while a task was pending (pasted text, BUG-029)
    context_only: list[str]  # ids of user messages refused as unsupported: they still ground the
                             # payee, but not amounts, units or the backstops (BUG-037)
    task: dict | None        # {"items": [{"utility", "call", "flags"}], "rounds", "awaiting"}
    route: dict | None
    reply: str               # shown to the user (may hold real values; never fed to a model)
    outcome: str             # chat | asked | done | stopped | error | cancelled


PICK_ANSWER = re.compile(r"\d{1,3}")   # \d is Unicode Nd only: int() parses it; "²" and "①" are not Nd (BUG-020)


def _norm(text: str) -> str:
    return " ".join(text.lower().strip(" .!?").split())


def build(session: Session, checkpointer=None):
    router_prompt = (PROMPTS_DIR / "router.txt").read_text(encoding="utf-8")
    route_schema = schemas.with_enum_items(
        schemas.load("core/route.llm.json"), "utilities", list(session.registry.utilities)
    )
    s = session.settings

    # ---- helpers ------------------------------------------------------------------
    def last_human(state: State) -> str:
        for m in reversed(state.get("messages", [])):
            if isinstance(m, HumanMessage):
                return m.content
        return ""

    def history(state: State) -> list[BaseMessage]:
        msgs = [m for m in state.get("messages", []) if isinstance(m, (HumanMessage, AIMessage))]
        return trim_messages(msgs, max_tokens=s.memory_messages, token_counter=len, strategy="last", start_on="human")

    def set_task_texts(state: State) -> None:
        msgs = state.get("messages", [])
        skip = set(state.get("consumed", []))
        context = set(state.get("context_only", []))
        mine = [m for m in msgs[state.get("anchor", 0):] if isinstance(m, HumanMessage) and m.id not in skip]
        session.task_texts = [m.content for m in mine]
        session.unsupported_free_texts = [m.content for m in mine if m.id not in context]

    def last_human_id(state: State) -> str | None:
        return next((m.id for m in reversed(state.get("messages", [])) if isinstance(m, HumanMessage)), None)

    def masker() -> CloudMasker:
        d = session.directory
        return CloudMasker(wallet_names=d.wallet_names, payee_names=d.mask_payees)

    def context_block(task: dict | None) -> str:
        # Saved payees are deliberately absent: the handler asks the engine about
        # each name in code, so the model never sees the payee list.
        d = session.directory
        lines = [
            "KNOWN WALLETS: " + json.dumps(d.wallet_names),
            "DOCUMENTS: " + json.dumps(sorted(session.documents)),
        ]
        if task:
            known = [{"utility": it["utility"], "known": {k: v for k, v in it["call"].items() if v is not None}}
                     for it in task.get("items", [])]
            waiting = (task.get("awaiting") or {}).get("question", "nothing")
            lines.append("PENDING TASK: " + json.dumps(known) + " | waiting for the answer to: " + waiting)
        else:
            lines.append("PENDING TASK: none")
        return "\n".join(lines)

    def finish(state: State, reply: str, outcome: str, task: dict | None, *, memory: str | None = None,
               new_anchor: bool = False, extra: dict | None = None) -> Command:
        n = len(state.get("messages", []))
        update: dict[str, Any] = {
            "messages": [AIMessage(memory if memory is not None else reply)],
            "reply": reply,
            "outcome": outcome,
            "task": task,
            **(extra or {}),
        }
        if new_anchor:
            update["anchor"] = n + 1
        if task is None:
            session.end_task()
        return Command(goto=END, update=update)

    def fail(state: State, err: PipelineError) -> Command:
        if err.code == "E_MODEL_UNAVAILABLE":     # transient: keep the task so the user can retry
            return finish(state, err.message, "error", state.get("task"), memory=err.memory)
        if err.code != "E_UNSUPPORTED":
            return finish(state, err.message, "error", None, new_anchor=True, memory=err.memory)
        # Keep the anchor: the next message often answers the reply ("which one first?",
        # "How much ETH should I send?"). Except for "several payments", the refused message
        # keeps grounding the payee only, so its "$5" or "usdc" can't refuse the answer too (BUG-037).
        extra = None
        last_id = last_human_id(state)
        if err.params.get("reason") != "multiple_payments" and last_id is not None:
            extra = {"context_only": [*state.get("context_only", []), last_id]}
        return finish(state, err.message, "error", None, memory=err.memory, extra=extra)

    def cancelled(state: State) -> Command:
        return finish(state, PipelineError("E_CANCELLED").message, "cancelled", None, new_anchor=True)

    def ask(state: State, task: dict, awaiting: dict, display: str | None = None, memory: str | None = None) -> Command:
        task = {**task, "awaiting": awaiting}
        return finish(state, display or awaiting["question"], "asked", task, memory=memory or awaiting["question"])

    # ---- nodes ----------------------------------------------------------------------
    def entry(state: State) -> Command:
        set_task_texts(state)
        task = state.get("task")
        awaiting = (task or {}).get("awaiting")
        answer = _norm(last_human(state))
        if task and answer in CANCEL:
            return cancelled(state)
        if not awaiting or awaiting["kind"] == "missing":
            return Command(goto="route")
        items = [dict(it, call=dict(it["call"]), flags=list(it["flags"])) for it in task["items"]]
        if awaiting["kind"] == "confirm":
            item = items[awaiting["item"]]
            if answer in YES:
                item["call"].update(awaiting["on_yes"])
                item["flags"].append(awaiting["flag"])
            elif answer in NO:
                if awaiting["on_no"] is None:
                    return cancelled(state)
                item["call"].update(awaiting["on_no"])
                item["flags"].append(awaiting.get("flag_no") or awaiting["flag"])
            elif answer in awaiting.get("answers", {}):
                item["call"].update(awaiting["answers"][answer])
                item["flags"].append(awaiting["flag"])
            else:
                return Command(goto="route")
            return Command(goto="check", update={"task": {**task, "items": items, "awaiting": None}})
        if awaiting["kind"] == "pick":
            if PICK_ANSWER.fullmatch(answer) and 1 <= int(answer) <= awaiting["n"]:
                session.picks[awaiting["handle"]] = int(answer) - 1
                return Command(goto="check", update={
                    "task": {**task, "awaiting": None},
                    "consumed": [*state.get("consumed", []), last_human_id(state)],
                })
            return Command(goto="route")
        if awaiting["kind"] == "batch":
            if answer in YES:
                return Command(goto="execute", update={"task": {**task, "awaiting": None, "batch_ok": True}})
            if answer in NO:
                return cancelled(state)
            return Command(goto="route")
        return Command(goto="route")

    def route(state: State) -> Command:
        task = state.get("task")
        system = (
            router_prompt
            + "\n\nUTILITIES:\n"
            + "\n".join(f"- {u['name']}: {u['summary']} (e.g. {'; '.join(u['examples'])})"
                        for u in session.registry.summaries())
            + "\n\n" + context_block(task)
        )
        try:
            r = session.gateway.invoke_json("router", system, history(state), route_schema, masker=masker())
        except PipelineError as err:
            return fail(state, err)
        data = r.data
        mode = data["mode"]
        utilities = list(dict.fromkeys(u for u in data.get("utilities", []) if u in session.registry.utilities))
        pending_q = ((task or {}).get("awaiting") or {}).get("question")
        # A chat or unclear message sent while a task is pending (often pasted text) is not
        # part of the task: it must not ground the payee or the amount (BUG-029).
        not_task = {"consumed": [*state.get("consumed", []), last_human_id(state)]} if task else None
        if mode == "chat":
            reply = (data.get("reply") or "").strip()[:1200] or "Okay."
            if pending_q:
                reply += f"\n\n(Still waiting on your earlier request: {pending_q})"
            return finish(state, reply, "chat", task, new_anchor=task is None, extra=not_task)
        if mode == "cancel":
            if task:
                return cancelled(state)
            return finish(state, "Okay, there's nothing in progress.", "chat", None, new_anchor=True)
        if mode == "unclear" or (not utilities and not task):
            if pending_q:
                return finish(state, pending_q, "asked", task, extra=not_task)
            return finish(state, UNCLEAR_REPLY, "chat", task, new_anchor=task is None, extra=not_task)
        if not utilities:
            utilities = [it["utility"] for it in task["items"]]
        note = None
        if task and not set(utilities) & {it["utility"] for it in task["items"]}:
            task, note = None, "I dropped the earlier unfinished request."
        return Command(goto="plan", update={"route": {"utilities": utilities, "note": note}, "task": task})

    def plan(state: State) -> Command:
        task = state.get("task")
        pending = {it["utility"]: it for it in (task or {}).get("items", [])}
        items = []
        try:
            for name in state["route"]["utilities"]:
                plugin = session.registry.utilities[name]
                m = plugin.manifest
                schema = schemas.with_max_items(schemas.load(m["args_llm_schema"]), "calls", m["max_calls_per_turn"])
                system = plugin.read_text(m["prompt"]) + "\n\n" + context_block(task)
                out = session.gateway.invoke_json(
                    "planner", system, history(state), schema, masker=masker(),
                    cloud_allowed=m.get("cloud", {}).get("planner", True),
                ).data
                prev = pending.get(name)
                calls = plugin.handler.merge([prev["call"]] if prev else None, out, session)
                for call in calls:
                    flags = prev["flags"] if prev and prev["call"] == call else []
                    items.append({"utility": name, "call": call, "flags": list(flags)})
        except PipelineError as err:
            return fail(state, err)
        rounds = (task or {}).get("rounds", 0)
        return Command(goto="check", update={"task": {"items": items, "rounds": rounds, "awaiting": None}})

    def check(state: State) -> Command:
        set_task_texts(state)
        task = state["task"]
        try:
            for i, item in enumerate(task["items"]):
                handler = session.registry.utilities[item["utility"]].handler
                result = handler.validate(item["call"], set(item["flags"]), session)
                if isinstance(result, Ok):
                    continue
                if isinstance(result, Missing):
                    rounds = task.get("rounds", 0) + 1
                    if rounds > s.max_clarify_rounds:
                        raise PipelineError("E_CLARIFY_LIMIT", missing=" and ".join(result.fields))
                    return ask(state, {**task, "rounds": rounds},
                               {"kind": "missing", "item": i, "fields": result.fields, "question": result.question})
                if isinstance(result, Confirm):
                    return ask(state, task, {
                        "kind": "confirm", "item": i, "flag": result.flag, "flag_no": result.flag_no,
                        "question": result.question,
                        "on_yes": result.on_yes, "on_no": result.on_no,
                        "answers": {k.lower(): v for k, v in result.answers.items()},
                    })
                if isinstance(result, NeedsRead):
                    return pick(state, task, result)
        except PipelineError as err:
            return fail(state, err)
        return Command(goto="prepare")

    def pick(state: State, task: dict, need: NeedsRead) -> Command:
        reader = session.registry.readers[need.reader].handler
        if need.handle not in session.candidates:
            session.candidates[need.handle] = reader.extract(
                session.documents[need.handle], session.directory.own_addresses)
        cands = session.candidates[need.handle]
        doc = session.documents[need.handle]
        options = "\n".join(f"  [{i}] {reader.describe(c)}" for i, c in enumerate(cands, start=1))
        question = (
            f"{doc.name} lists {len(cands)} payment(s). A changed or extra address in a document is a common "
            f"fraud trick, so check it against a source you trust.\n{options}\n"
            f"Type the number to use (1-{len(cands)}), or cancel."
        )
        memory = f"I showed {len(cands)} payment option(s) from {need.handle} and asked the user to type a number or cancel."
        return ask(state, task, {"kind": "pick", "handle": need.handle, "n": len(cands), "question": memory},
                   display=question, memory=memory)

    def prepare(state: State) -> Command:
        task = state["task"]
        session.prepared = []
        lines = []
        try:
            for item in task["items"]:
                plugin = session.registry.utilities[item["utility"]]
                action = plugin.handler.prepare(item["call"], set(item["flags"]), session)
                action.notes.extend(flow_policy.check(plugin.manifest, action.args, session))
                session.prepared.append(action)
                lines.append(plugin.handler.describe(action, session))
        except PipelineError as err:
            return fail(state, err)
        effectful = [a for a in session.prepared if a.effectful]
        if len(effectful) > 1 and not task.get("batch_ok"):
            question = "I'll do these in order, stopping at the first failure:\n" + "\n".join(
                f"  {i}. {line}" for i, line in enumerate(lines, start=1)) + "\nGo ahead? (yes / no)"
            return ask(state, task, {"kind": "batch", "question": "Asked to confirm a batch of actions."},
                       display=question, memory="I asked the user to confirm a batch of actions.")
        session.emit("\n".join(lines))
        return Command(goto="execute")

    def execute(state: State) -> Command:
        results = []
        try:
            for i, action in enumerate(session.prepared, start=1):
                handler = session.registry.utilities[action.utility].handler
                outcome = handler.execute(action, session)
                results.append(outcome)
                if outcome.status != "done":
                    break
        except PipelineError as err:
            return fail(state, err)
        finally:
            session.refresh_directory()   # the engine may have saved a new payee during the run
        total = len(session.prepared)
        if total == 1:
            reply = results[0].message
        else:
            parts = [f"  {i}. {r.status}: {r.message}" for i, r in enumerate(results, start=1)]
            parts += [f"  {i}. not run" for i in range(len(results) + 1, total + 1)]
            reply = "\n".join(parts)
        status = "done" if all(r.status == "done" for r in results) and len(results) == total else "stopped"
        memory = "The request was handed to the policy engine; outcome: " + status + "."
        return finish(state, reply, status, None, memory=memory, new_anchor=True)

    g = StateGraph(State)
    for name, fn in (("entry", entry), ("route", route), ("plan", plan), ("check", check),
                     ("prepare", prepare), ("execute", execute)):
        g.add_node(name, fn)
    g.add_edge(START, "entry")
    return g.compile(checkpointer=checkpointer or InMemorySaver())


def run_turn(graph, session: Session, raw: str, thread_id: str = "cli") -> tuple[str, str]:
    """One user message through ingest and the graph. Returns (reply to show, outcome)."""
    try:
        masked = session.ingest(raw)
    except PipelineError as err:
        return err.message, "rejected"
    if masked is None:
        return "", "empty"
    state = graph.invoke({"messages": [HumanMessage(masked)]}, {"configurable": {"thread_id": thread_id}})
    return session.display(state.get("reply", "")), state.get("outcome", "")
