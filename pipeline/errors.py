"""Outcome exceptions. Every message shown to the user is written here or in code, never by a model."""
from __future__ import annotations


class PipelineStop(Exception):
    """Base class: the pipeline stops and writes no output file."""

    code = "stopped"

    def __init__(self, message: str, *, code: str | None = None, detail: object = None):
        super().__init__(message)
        if code:
            self.code = code
        self.detail = detail


class NeedsClarification(PipelineStop):
    """A soft stop: something is missing, ambiguous or conflicting. Ask the user."""

    code = "clarify"


class Unsupported(PipelineStop):
    """The request is outside what this access layer can prepare (recurring, tokens, contracts...)."""

    code = "unsupported"


class Rejected(PipelineStop):
    """A hard stop: unsafe input or an output that failed validation (secret, tampering, attack)."""

    code = "rejected"


class ModelUnavailable(PipelineStop):
    """The configured local model could not be reached. Fail closed: no fallback to a cloud model."""

    code = "model_unavailable"


# Fixed clarification texts, keyed by the reason codes the P-LLM may return.
# The model chooses a code; it never writes the question the user sees.
CLARIFY_QUESTIONS = {
    "missing_recipient": "Who should receive the payment? Give a saved contact name or a full 0x address.",
    "missing_amount": "How much should be sent? Give an amount with a unit, for example 0.05 ETH.",
    "ambiguous_recipient": "The recipient is ambiguous. Which single contact or full address do you mean?",
    "ambiguous_amount": "The amount is ambiguous. Which exact amount, with a unit, should each recipient get?",
    "negated_or_hypothetical": "Your message reads as a question, a negation or a hypothetical. "
                               "Do you want to prepare a payment now? If so, restate it as an instruction.",
    "unknown_contact": "That name is not in your saved contacts. Use a saved contact name or a full 0x address.",
    "missing_document": "You referred to a document, but none is attached. Attach it or give the details directly.",
    "multiple_interpretations": "The request can be read in more than one way. Please restate it with one "
                                "recipient and one amount per payment.",
    "unused_value": "Your message contains an address or amount that would not be used. "
                    "Remove it or say which payment it belongs to.",
    "arithmetic_required": "That needs a calculated amount (a split, percentage or total). "
                           "Give the exact amount each recipient should receive.",
    "unit_missing": "Which unit is the amount in: ETH, gwei or wei?",
    "payer_unknown": "Which of your wallets should pay?",
    "document_conflict": "The document and your message disagree. Which value is correct?",
    "selection_empty": "No document entries matched your selection. Which entries should be paid?",
    "other": "Please restate the payment with a recipient and an amount.",
}
