
"""Run the privileged transfer planner.

Example:
    set GEMINI_API_KEY=your-key
    python -m pipeline.demo "Send 0.01 ETH to Vinay"
"""
from __future__ import annotations

import os
import sys

from .pllm.planner import (
    PlannerConfigurationError,
    PlanningUnavailable,
    build_default_planner_from_env,
)
from .pllm.prompt import PlannerContext


DEMO_PAYER = "0x0000000000000000000000000000000000000001"

DEMO_RECIPIENTS = {
    "Vinay": "0x0000000000000000000000000000000000000002",
    "Priya": "0x0000000000000000000000000000000000000003",
}


def main() -> None:
    prompt = " ".join(sys.argv[1:]).strip()
    if not prompt:
        sys.exit("error: provide a transfer request")

    context = PlannerContext(
        payer_address=os.environ.get("PLLM_PAYER_ADDRESS", DEMO_PAYER),
        recipients=DEMO_RECIPIENTS,
    )

    try:
        planner = build_default_planner_from_env()
        transfer = planner.plan(prompt, context)
    except (PlannerConfigurationError, PlanningUnavailable) as exc:
        print(f"error: {exc}", file=sys.stderr)
        raise SystemExit(1) from exc

    print(transfer.model_dump_json(indent=2))


if __name__ == "__main__":
    main()