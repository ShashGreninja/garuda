"""What the planner (P-LLM) may be told about the interpreter's state.

Names only. No addresses, no document text, no file names, no record values.
Anything that goes to a model from here is built field by field, so a new field
on State can never leak by accident.
"""
from __future__ import annotations

from .orchestrator import State


def planner_view(state: State) -> dict:
    return {
        "contacts": sorted(state.contacts),
        "documents": {f"${key}": "an attached document" for key in sorted(state.documents)},
        "tools": ["extract_record", "prepare_transfer", "ask_clarification"],
    }
