"""Typed errors with fixed user messages.

Every failure in the pipeline becomes a PipelineError. Its message comes from a
template here, never from a model and never from document text, so it is safe
to print and to keep in (masked) conversation memory.
"""
from __future__ import annotations

TEMPLATES: dict[str, str] = {
    "E_SENSITIVE_INPUT": "That looks like {kind}. I never need it and didn't keep it. If it is real, treat it as exposed.{hint}",
    "E_TOO_LONG": "That's too long ({length} characters). Please keep a message under {limit}.",
    "E_BAD_ADDRESS": "'{value}' isn't a valid address. An address is 0x followed by 40 hex characters.",
    "E_BAD_CHECKSUM": "That address fails its EIP-55 checksum, so it probably has a typo. Please check it and type it again.",
    "E_MODEL_UNAVAILABLE": "I couldn't get an answer from a model ({detail}). Nothing was sent.",
    "E_MODEL_ASK": "The {role} model failed ({detail}); its fallback needs your go-ahead.",
    "E_PLAN_REJECTED": "I couldn't turn that into a safe request ({detail}). Please rephrase it.",
    "E_SCRIPT_REJECTED": "The program I wrote for this didn't pass the interpreter's checks ({detail}). Nothing was sent; please rephrase.",
    "E_SCRIPT_FAILED": "The program stopped at line {line}: {detail}. Nothing was sent.",
    "E_INTERPRETER": "The interpreter failed ({detail}). Nothing was sent.",
    "E_UNGROUNDED": "The plan used {what} that you didn't type. Nothing was sent; please say it explicitly.",
    "E_UNSUPPORTED": "{detail}",
    "E_WEB_UNAVAILABLE": "I couldn't read {name}: {detail}. Nothing from it was used.",
    "E_AMOUNT_INVALID": "{detail}",
    "E_DOCUMENT": "I found nothing usable in {name} ({detail}).",
    "E_DOCUMENT_BLOCKED": "I can't use {name}: {detail}. Nothing from it was read.",
    "E_DOCUMENT_LOCAL": ("{name} may only be read on this machine, and no local model is set to read documents. "
                         "Pick a local document model in Preferences, or attach it again to choose. "
                         "Nothing from it was read."),
    "E_DOCUMENT_UNKNOWN": "The plan named {handle}, which isn't an attached document, web page or paste.",
    "E_FLOW_BLOCKED": "A value from {source} can't be used for '{arg}'. Nothing was sent.",
    "E_PAYLOAD_INVALID": "The request didn't pass the final check ({detail}). Nothing was sent.",
    "E_SAME_WALLET": "The payer and the payee are the same wallet ('{name}'). Nothing was sent.",
    "E_ENGINE_UNREACHABLE": "The policy engine isn't reachable ({detail}). Nothing was sent.",
    "E_ENGINE_PROTOCOL": "The policy engine sent something I don't understand ({detail}). Nothing more was sent.",
    "E_CANCELLED": "Cancelled. Nothing was sent.",
    "E_CONFIG": "Configuration problem: {detail}",
}

# Conversation-memory text for errors whose user-facing message interpolates an
# untrusted string (a document filename, a reader source). Memory is replayed into
# the privileged P-LLM prompt, so it must never carry that text verbatim.
MEMORY_TEMPLATES: dict[str, str] = {
    "E_DOCUMENT": "I found nothing usable in that document.",
    "E_DOCUMENT_BLOCKED": "I couldn't use that document. Nothing from it was read.",
    "E_DOCUMENT_LOCAL": "That document may only be read on this machine, and no local reader is set. Nothing from it was read.",
    "E_WEB_UNAVAILABLE": "I couldn't read that web page. Nothing from it was used.",
    "E_FLOW_BLOCKED": "A value from an untrusted source can't be used for '{arg}'.",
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
