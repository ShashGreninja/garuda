"""LLM access layer: natural-language payment requests -> reviewed policy-engine input.

Read docs/LLM-ARCHITECTURE.md first. The one-line summary:

    Models interpret. Code decides. The user binds. The policy engine signs.

No module in this package can sign, broadcast, or read a private key.
"""

__version__ = "1.0.0"
