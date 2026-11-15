"""The turn as a LangGraph graph.

    START -> plan --chat----------------------------------> END
                  \\-program-> interpret -> release -> deliver -> END
    (any node that fails sets `error` and goes to END)

- plan:      the P-LLM, once (pllm/planner.py)
- interpret: the program in a separate process (interpreter/job.py)
- release:   the gate (gate/release.py): picks, trust rules, unmasking, envelope, final check
- deliver:   the policy-engine layer over its socket (engine/)

State holds masked text only. `messages` is the conversation memory (LangGraph
`add_messages` + `InMemorySaver`, RAM only, per thread), trimmed with LangChain's
`trim_messages` before every P-LLM call. Program results are never added to it:
the P-LLM remembers its own reply and the engine's codes, nothing more.
"""
from __future__ import annotations

import logging
from typing import Annotated, TypedDict

from langchain_core.messages import AnyMessage, HumanMessage, trim_messages
from langgraph.checkpoint.memory import InMemorySaver
from langgraph.graph import END, START, StateGraph
from langgraph.graph.message import add_messages

from ..core.errors import PipelineError
from ..core.progress import Phase
from ..engine.context import deliver, load_context
from ..gate.release import Gate, GateInput
from ..pllm.planner import memory_reply
from ..readers.document.prepare import for_job
from .session import Session

log = logging.getLogger("pipeline.graph")


class TurnState(TypedDict, total=False):
    messages: Annotated[list[AnyMessage], add_messages]
    message: str                 # this turn's masked user text
    kind: str                    # "chat" | "program"
    reply: str
    script: str
    schemas: dict
    model: str
    result: dict                 # interpreter result
    released: dict               # {"requests", "mode"} (attachments stay in the session)
    outcome: str
    error: dict                  # {"code", "message"}


def build(session: Session):
    gate = Gate(session.ui)
    released_store: dict = {}

    def fail(exc: PipelineError, memory: str | None = None) -> dict:
        return {"error": {"code": exc.code, "message": exc.message},
                "messages": [memory_reply("error", memory or exc.memory)]}

    def plan(state: TurnState) -> dict:
        history = trim_messages(state.get("messages", [])[:-1], max_tokens=session.settings.memory_messages,
                                token_counter=len, strategy="last", start_on="human")
        try:
            ctx = load_context(session.engine, session.settings.default_payer, session.doc_types())
            res = session.planner.plan(list(history), state["message"], ctx)
        except PipelineError as exc:
            return fail(exc)
        out = res.output
        upd = {"kind": out.kind, "reply": out.reply or "", "model": f"{res.backend}:{res.model}"}
        if out.kind == "program":
            upd.update({"script": out.script, "schemas": out.schemas or {}})
            session.context = ctx
        else:
            upd["messages"] = [memory_reply("chat", out.reply or "")]
        return upd

    def route(state: TurnState) -> str:
        if state.get("error"):
            return END
        return "interpret" if state.get("kind") == "program" else END

    def interpret(state: TurnState) -> dict:
        ctx = session.context
        job = {"script": state["script"], "schemas": state.get("schemas") or {},
               "documents": {h: for_job(d) for h, d in session.documents.items()},
               "unusable": dict(session.unusable),
               "default_payer": ctx.default_payer, "wallets": ctx.wallets}
        try:
            with session.gateway.phase(Phase.RUNNING):
                result = session.run_interpreter(job)
        except PipelineError as exc:
            return fail(exc)
        if not result.get("ok"):
            err = result.get("error") or {}
            return {"error": {"code": err.get("code", "E_INTERPRETER"), "message": err.get("message", "failed")},
                    "messages": [memory_reply("error", err.get("memory", "The program failed."))]}
        return {"result": result}

    def release(state: TurnState) -> dict:
        if state.get("error"):
            return {}
        ctx = session.context
        try:
            rel = gate.release(GateInput(
                result=state["result"], vault=session.vault, user_texts=session.user_texts,
                wallets=ctx.wallets, default_payer=ctx.default_payer, requested_at=session.requested_at,
                prompt=state["message"], script=state["script"], model=state.get("model", ""),
                sources=dict(session.sources),
            ))
        except PipelineError as exc:
            return fail(exc)
        released_store["last"] = rel
        return {"released": {"requests": rel.requests, "mode": rel.mode}}

    def send(state: TurnState) -> dict:
        if state.get("error"):
            return {}
        rel = released_store.pop("last")
        if session.engine is None:
            return fail(PipelineError("E_ENGINE_UNREACHABLE", detail="no engine configured"))
        try:
            with session.gateway.phase(Phase.ENGINE):
                outcome = deliver(session.engine, rel, session.ui)
        except PipelineError as exc:
            return fail(exc)
        intents = ", ".join(r["intent"] for r in rel.requests)
        return {"outcome": outcome,
                "messages": [memory_reply("program", f"{state.get('reply', '')} [sent: {intents}; engine: {outcome}]")]}

    def after(state: TurnState) -> str:
        return END if state.get("error") else "next"

    g = StateGraph(TurnState)
    g.add_node("plan", plan)
    g.add_node("interpret", interpret)
    g.add_node("release", release)
    g.add_node("deliver", send)
    g.add_edge(START, "plan")
    g.add_conditional_edges("plan", route, {"interpret": "interpret", END: END})
    g.add_conditional_edges("interpret", after, {"next": "release", END: END})
    g.add_conditional_edges("release", after, {"next": "deliver", END: END})
    g.add_edge("deliver", END)
    return g.compile(checkpointer=InMemorySaver())


def run_turn(graph, session: Session, raw: str | list, thread: str = "cli") -> TurnState | None:
    """One user message through the graph. Returns the final state, or None for empty input.
    `raw` is the typed text, or typed/pasted segments (readers/paste/terminal.py)."""
    try:
        masked = session.ingest(raw)
    except PipelineError as exc:
        session.ui.say(exc.message)
        return {"error": {"code": exc.code, "message": exc.message}}
    if masked is None:
        return None
    reset = {"kind": "", "reply": "", "script": "", "schemas": {}, "result": {}, "released": {},
             "outcome": "", "error": {}, "model": ""}
    state = graph.invoke({**reset, "message": masked, "messages": [HumanMessage(masked)]},
                         config={"configurable": {"thread_id": thread}})
    if state.get("error"):
        session.ui.say(state["error"]["message"])
    elif state.get("kind") == "chat":
        session.ui.say(f"assistant> {session.vault.unmask(state.get('reply', ''))}")
    return state


__all__ = ["TurnState", "build", "run_turn"]
