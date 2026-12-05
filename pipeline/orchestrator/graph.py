"""The turn as a LangGraph graph.

    START -> plan --chat-----------------------> END
                  \\-program-> interpret -> release -> END
    (any node that fails sets `error` and goes to END)

- plan:      the P-LLM, once (pllm/planner.py)
- interpret: the program in a separate process (interpreter/job.py)
- release:   the gate (gate/release.py): picks, trust rules, unmasking, envelope, final check.
             The `Released` is handed back (`session.released`); serve.py sends it to the
             wallet as `reply`, and the wallet runs it on the engine (PIPELINE-STDIO.md).

State holds masked text only. `messages` is the conversation memory (LangGraph
`add_messages` + `InMemorySaver`, RAM only, per thread), trimmed with LangChain's
`trim_messages` before every P-LLM call. Program results are never added to it:
the P-LLM remembers its own reply and the engine's codes (the wallet's `note`), nothing more.
"""
from __future__ import annotations

import logging
from typing import Annotated, TypedDict

from langchain_core.messages import AnyMessage, HumanMessage, trim_messages
from langgraph.checkpoint.memory import InMemorySaver
from langgraph.graph import END, START, StateGraph
from langgraph.graph.message import add_messages

from ..core import telemetry
from ..core.errors import PipelineError
from ..core.progress import Phase
from ..engine.context import load_context
from ..gate.release import Gate, GateInput
from ..pllm.planner import memory_reply, payment_support
from ..readers.document.prepare import for_job
from .payment_reference import conflicting_recipient_references, history_payment_number, replay_payment, saved_payment
from .session import Session
from .taint import safe_memory, untrusted_texts

log = logging.getLogger("pipeline.graph")


class TurnState(TypedDict, total=False):
    messages: Annotated[list[AnyMessage], add_messages]
    message: str                 # this turn's masked user text
    hint: str                    # code-written context from the wallet (an onboarding question), not user words
    typed_only: bool             # this turn contains no paste segments
    resolved_payment: bool      # code built the complete payment from an explicit reference
    confirmed_replay: bool       # the user selected and confirmed a payment from history
    kind: str                    # "chat" | "program"
    reply: str
    script: str
    schemas: dict
    model: str
    result: dict                 # interpreter result
    released: dict               # {"requests", "mode"} (the Released itself is session.released)
    error: dict                  # {"code", "message"}


def labels(ctx) -> dict:
    """The engine's payment-request labels (`query context` `requests`) for the gate's id grounding."""
    return {"request_labels": ctx.requests or []}


def build(session: Session):
    gate = Gate(session.ui)

    def remember(kind: str, text: str, code: str = "", result: dict | None = None, fallback: str | None = None):
        """Every memory line the graph keeps, checked for untrusted text first (D128)."""
        return memory_reply(kind, safe_memory(text, untrusted_texts(session.documents, result), code, fallback))

    def fail(exc: PipelineError, memory: str | None = None, result: dict | None = None) -> dict:
        return {"error": {"code": exc.code, "message": exc.message},
                "messages": [remember("error", memory or exc.memory, exc.code, result)]}

    def plan(state: TurnState) -> dict:
        with telemetry.span("pipeline.plan", session.otel_parent) as sp:
            upd = _plan(state)
            sp.set("reply.kind", upd.get("kind") or "error")
            if upd.get("error"):
                sp.code(upd["error"]["code"])
            return upd

    def _plan(state: TurnState) -> dict:
        if state.get("typed_only") and conflicting_recipient_references(state["message"]):
            reply = ("Did you mean the recipients of the last payment, or everyone in your saved payee list? "
                     "Say ‘repeat my last payment’ to see the original, or say how much to send to all saved payees.")
            return {"kind": "chat", "reply": reply, "messages": [remember("chat", reply)]}
        # No start_on="human": an engine note (the wallet's `note` for a turn the mock handled)
        # may open the conversation, and it must reach the P-LLM.
        history = trim_messages(state.get("messages", [])[:-1], max_tokens=session.settings.memory_messages,
                                token_counter=len, strategy="last")
        if state.get("typed_only") and conflicting_recipient_references(state["message"]):
            reply = "Should I use the recipients of the last payment, or everyone currently in your saved payee list?"
            return {"kind": "chat", "reply": reply, "messages": [remember("chat", reply)]}
        try:
            ctx = load_context(session.engine, session.settings.default_payer, session.doc_types())
            if state.get("typed_only") and (number := history_payment_number(state["message"])):
                payment = replay_payment(session.engine, ctx, session.ui, number)
                if payment is None:
                    reply = "Nothing was sent. To pick another payment, say its position, for example ‘repeat payment #2’."
                    return {"kind": "chat", "reply": reply, "messages": [remember("chat", reply)]}
                session.context = ctx
                return {"kind": "program", "reply": "Repeat the payment you confirmed.", "result": payment,
                        "resolved_payment": True, "confirmed_replay": True}
            if state.get("typed_only") and (payment := saved_payment(state["message"], ctx)):
                session.context = ctx
                return {"kind": "program", "reply": "Pay everyone in your saved payee list.",
                        "result": payment, "resolved_payment": True}
            if state.get("hint"):
                asked = f"the wallet asked the user: {state['hint']}"
                ctx.engine_note = f"{ctx.engine_note}; {asked}" if ctx.engine_note else asked
            res = session.planner.plan(list(history), state["message"], ctx)
        except PipelineError as exc:
            return fail(exc)
        out = res.output
        upd = {"kind": out.kind, "reply": out.reply or "", "model": f"{res.backend}:{res.model}"}
        if out.kind == "program":
            upd.update({"script": out.script, "schemas": out.schemas or {}})
            session.context = ctx
        else:
            reply = out.reply or ""
            # Keep capability claims in these common stablecoin questions code-written.
            text = state["message"].lower()
            if "usdt" in text and "usdc" in text and any(
                word in reply.lower() for word in ("support", "rate", "quote", "payment", "transaction")
            ):
                if "difference" in text or "differ" in text or "compare" in text:
                    reply = ("USDC and USDT are different stablecoins, issued by Circle and Tether respectively. "
                             "The wallet can check Sepolia pool quotes for either token and may refuse a quote if the pools disagree. "
                             f"{payment_support(ctx.assets)}")
                elif any(word in text for word in ("asked", "wanted", "meant", "instead", "gave")):
                    reply = ("A USDT quote needs a USDT pool lookup on Sepolia. A USDC quote is for a different token. "
                             f"{payment_support(ctx.assets)}")
                upd["reply"] = reply
            upd["messages"] = [remember("chat", reply, fallback="(a chat reply)")]
        return upd

    def route(state: TurnState) -> str:
        if state.get("error"):
            return END
        if state.get("resolved_payment"):
            return "release"
        return "interpret" if state.get("kind") == "program" else END

    def interpret(state: TurnState) -> dict:
        with telemetry.span("pipeline.interpret", session.otel_parent) as sp:
            upd = _interpret(state)
            outcome = (upd.get("error") or {}).get("code", "ok")
            sp.code(outcome)
            telemetry.count("ef_pipeline_interpreter_total", outcome=outcome)
            return upd

    def _interpret(state: TurnState) -> dict:
        ctx = session.context
        job = {"script": state["script"], "schemas": state.get("schemas") or {},
               "documents": {h: for_job(d) for h, d in session.documents.items()},
               "unusable": dict(session.unusable),
               "default_payer": ctx.default_payer, "wallets": ctx.wallets}
        if session.config is not None:
            job["config"] = session.config     # the Q-LLM's model settings (PIPELINE-STDIO section 5)
        try:
            with session.gateway.phase(Phase.RUNNING):
                result = session.run_interpreter(job)
                err = result.get("error") or {}
                if not result.get("ok") and err.get("code") == "E_MODEL_ASK" and job.get("config"):
                    q = job["config"]["qllm"]
                    answer = session.ui.fallback("qllm", q["primary"], err.get("detail", ""), q.get("fallback"))
                    if answer in ("once", "always"):
                        cfg = {**job["config"], "qllm": {**q, "on_fail": "auto"}}
                        if answer == "always":
                            session.config = cfg
                        result = session.run_interpreter({**job, "config": cfg})
                    else:
                        session.config = {**job["config"], "qllm": {**q, "on_fail": "off"}}
        except PipelineError as exc:
            return fail(exc)
        if not result.get("ok"):
            err = result.get("error") or {}
            return {"error": {"code": err.get("code", "E_INTERPRETER"), "message": err.get("message", "failed")},
                    "messages": [remember("error", err.get("memory", "The program failed."),
                                          err.get("code", "E_INTERPRETER"), result)]}
        return {"result": result}

    def release(state: TurnState) -> dict:
        if state.get("error"):
            return {}
        with telemetry.span("pipeline.release", session.otel_parent) as sp:
            upd = _release(state)
            released = upd.get("released") or {}
            outcome = (upd.get("error") or {}).get("code", "ok")
            sp.code(outcome)
            if released:
                sp.set("gate.mode", released.get("mode", "")).set("requests", len(released.get("requests") or []))
            telemetry.count("ef_pipeline_gate_total", outcome=outcome)
            return upd

    def _release(state: TurnState) -> dict:
        ctx = session.context
        try:
            rel = gate.release(GateInput(
                result=state["result"], vault=session.vault, user_texts=session.user_texts,
                wallets=ctx.wallets, default_payer=ctx.default_payer, requested_at=session.requested_at,
                prompt=state["message"], script=state["script"], model=state.get("model", ""),
                sources=dict(session.sources), confirmed_replay=state.get("confirmed_replay", False), **labels(ctx),
            ))
        except PipelineError as exc:
            return fail(exc, result=state.get("result"))
        session.released = rel
        intents = ", ".join(str(r.get("intent", "if")) for r in rel.requests)
        rate_notes = []
        for req in rel.requests:
            if req.get("intent") == "rate":
                amount = f" amount {req['amount']}" if req.get("amount") else " (default amount)"
                rate_notes.append(f"{req['base']} to {req['quote']}{amount}")
        rate_context = f" Rate requests: {'; '.join(rate_notes)}." if rate_notes else ""
        return {"released": {"requests": rel.requests, "mode": rel.mode},
                "messages": [remember("program", f"{state.get('reply', '')} [handed to the wallet: {intents}]{rate_context}",
                                      "", state.get("result"), fallback=f"[handed to the wallet: {intents}]")]}

    def after(state: TurnState) -> str:
        return END if state.get("error") else "next"

    g = StateGraph(TurnState)
    g.add_node("plan", plan)
    g.add_node("interpret", interpret)
    g.add_node("release", release)
    g.add_edge(START, "plan")
    g.add_conditional_edges("plan", route, {"interpret": "interpret", "release": "release", END: END})
    g.add_conditional_edges("interpret", after, {"next": "release", END: END})
    g.add_edge("release", END)
    return g.compile(checkpointer=InMemorySaver())


def run_turn(graph, session: Session, raw: str | list, thread: str = "wallet", hint: str = "") -> TurnState | None:
    """One user message through the graph. Returns the final state, or None for empty input.
    `raw` is the typed text, or typed/pasted segments. Nothing is shown or sent here: the
    state's `error`, chat `reply` or `released` (the gate's `Released`) is the answer.
    Engine answers the wallet reported since the last turn (`session.notes`) go into the
    memory first, so a follow-up can be planned."""
    session.released = None
    # The graph's nodes may run on another thread, so their spans take the parent from here.
    session.otel_parent = telemetry.traceparent()
    try:
        with telemetry.span("pipeline.ingest"):
            masked = session.ingest(raw)
    except PipelineError as exc:
        telemetry.count("ef_pipeline_ingest_rejections_total", code=exc.code)
        return {"error": {"code": exc.code, "message": exc.message}}
    if masked is None:
        return None
    notes = [memory_reply("program", n) for n in session.notes]
    session.notes = []
    reset = {"kind": "", "reply": "", "script": "", "schemas": {}, "result": {}, "released": {},
             "error": {}, "model": "", "hint": hint, "resolved_payment": False, "confirmed_replay": False,
             "typed_only": isinstance(raw, str) or all(segment.kind == "typed" for segment in raw)}
    state = graph.invoke({**reset, "message": masked, "messages": [*notes, HumanMessage(masked)]},
                         config={"configurable": {"thread_id": thread}})
    if not state.get("error") and state.get("kind") == "program":
        state = {**state, "released": session.released}
    return state


__all__ = ["TurnState", "build", "run_turn"]
