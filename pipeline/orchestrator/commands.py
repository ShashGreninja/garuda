"""Commands typed by the user and handled in code, before any model sees the message.

    attach <file>           prepare a document (report, maybe a question) and add it as $docN
    safety                  show the injection safety level
    safety easy|medium|hard set it (applies to documents, web pages and pastes from now on)

Neither the P-LLM nor a document can run these: they are recognised here, on the raw
text the user typed, and never reach the graph.
"""
from __future__ import annotations

from ..core.errors import PipelineError
from ..readers.document.decide import LEVELS
from .session import Session


def handle(session: Session, text: str) -> str | None:
    """The reply for a command, or None when `text` is not a command."""
    t = text.strip()
    low = t.lower()
    if low == "safety":
        return (f"Injection safety level: {session.level} (easy | medium | hard). "
                f"Change it with: safety <level>")
    if low.startswith("safety "):
        try:
            level = session.set_level(low.split(None, 1)[1])
        except PipelineError as exc:
            return exc.message
        return f"Injection safety level set to {level}. It applies to documents, web pages and pastes from now on."
    if low.startswith("attach "):
        try:
            return f"Attached as {session.attach(t[7:].strip())}."
        except PipelineError as exc:
            return exc.message
    return None


__all__ = ["LEVELS", "handle"]
