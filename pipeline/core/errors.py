"""Typed errors with fixed user messages.

Every failure in the pipeline becomes a PipelineError. Its message comes from a
template here, never from a model and never from document text, so it is safe
to print and to keep in (masked) conversation memory.
"""
from __future__ import annotations

TEMPLATES: dict[str, str] = {
    "E_SENSITIVE_INPUT": "That looks like {kind}. I never need it and didn't keep it. If it is real, treat it as exposed.",
    "E_TOO_LONG": "That's too long ({length} characters). Please keep a message under {limit}.",
    "E_BAD_ADDRESS": "'{value}' isn't a valid address. An address is 0x followed by 40 hex characters.",
    "E_BAD_CHECKSUM": "That address fails its EIP-55 checksum, so it probably has a typo. Please check it and type it again.",
    "E_MODEL_UNAVAILABLE": "I couldn't get an answer from a model ({detail}). Nothing was sent.",
    "E_PLAN_REJECTED": "I couldn't turn that into a safe request ({detail}). Please rephrase it.",
    "E_UNSUPPORTED": "{detail}",
    "E_CLARIFY_LIMIT": "I still don't have {missing}. Let's start again: tell me the whole payment in one message.",
    "E_AMOUNT_INVALID": "{detail}",
    "E_DOCUMENT": "I found no usable payment in {name} ({detail}).",
    "E_DOCUMENT_BLOCKED": "I can't use {name}: {detail}. Nothing from it was read.",
    "E_FLOW_BLOCKED": "A value from {source} can't be used for '{arg}' without your explicit choice.",
    "E_CONTACT_UNCONFIRMED": "'{arg}' was marked as one of your saved entries, but the policy engine doesn't confirm it. Nothing was sent.",
    "E_PAYLOAD_INVALID": "The payment details didn't pass the final check ({detail}). Nothing was sent.",
    "E_BURN_ADDRESS": "That is the zero address or a precompile; ETH sent there is lost for good. Nothing was sent.",
    "E_SAME_WALLET":"The payer and the payee are the same wallet ('{name}'). Nothing was sent.",
    "E_ENGINE_MISSING": "The policy engine isn't reachable (tried: {cmd}). Nothing was sent.",
    "E_ENGINE_STOPPED": "The policy engine stopped this transfer (exit code {exit_code}); its reason is shown above. Nothing was sent unless it printed a transaction hash.",
    "E_CANCELLED": "Cancelled. Nothing was sent.",
    "E_CONFIG": "Configuration problem: {detail}",
}

# Conversation-memory text for errors whose user-facing message interpolates an
# untrusted string (a document filename, a reader source). Memory is replayed into
# the privileged router/planner prompt, so it must never carry that text verbatim.
MEMORY_TEMPLATES: dict[str, str] = {
    "E_DOCUMENT": "I found no usable payment in that document.",
    "E_DOCUMENT_BLOCKED": "I couldn't use that document. Nothing from it was read.",
    "E_FLOW_BLOCKED": "A value from an untrusted source can't be used for '{arg}' without your explicit choice.",
}


class PipelineError(Exception):
    """A failure with a code and a templated, user-safe message."""

    def __init__(self, code: str, **params: object):
        if code not in TEMPLATES:
            raise ValueError(f"unknown error code {code}")
        self.code = code
        self.params = params
        super().__init__(self.message)

    @property
    def message(self) -> str:
        try:
            return TEMPLATES[self.code].format(**self.params)
        except (KeyError, IndexError):
            return TEMPLATES[self.code]

    @property
    def memory(self) -> str:
        template = MEMORY_TEMPLATES.get(self.code)
        if template is None:
            return self.message
        try:
            return template.format(**self.params)
        except (KeyError, IndexError):
            return template

    def as_dict(self) -> dict:
        return {"code": self.code, "message": self.message}
