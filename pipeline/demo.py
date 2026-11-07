"""Try the P-LLM + interpreter on your own Ollama.

    python -m pipeline.demo "Send 0.01 ETH to Vinay"
    OLLAMA_MODEL=qwen3:8b python -m pipeline.demo "Pay all employees by role"
"""
import os
import sys
from decimal import Decimal

from .interpreter.orchestrator import Interpreter, PlanRejected, Record, State
from .pllm.planner import OllamaBackend, Planner
from .pllm.prompt import PlannerContext

state = State(
    contacts={"Vinay": "0x" + "11" * 20, "Priya": "0x" + "33" * 20},
    rules={"role_limits": {"Associate": Decimal("0.04"), "Analyst": Decimal("0.02")}},
)
state.records = {
    "r1": Record({"name": "Alice", "role": "Associate", "address": "0x" + "22" * 20}, "demo row 1"),
    "r2": Record({"name": "Bob", "role": "Analyst", "address": "0x" + "44" * 20}, "demo row 2"),
}
state.lists = {"employees": ["r1", "r2"]}

ctx = PlannerContext(
    contact_names=list(state.contacts),
    handles={"$employees": "list of records with name, role, address"},
    rule_tables={"role_limits": "max ETH per employee role"},
)

if __name__ == "__main__":
    prompt = " ".join(sys.argv[1:]) or "Send 0.01 ETH to Vinay"
    planner = Planner(OllamaBackend(model=os.environ.get("OLLAMA_MODEL", "qwen3:8b")))
    plan = planner.plan(prompt, ctx)
    print("PLAN:", plan.model_dump_json(indent=2))
    try:
        for a in Interpreter(prompt, state).run(plan):
            print("ACTION:", a, "| needs_approval:", getattr(a, "needs_approval", "-"))
    except PlanRejected as e:
        print("REJECTED:", e)
