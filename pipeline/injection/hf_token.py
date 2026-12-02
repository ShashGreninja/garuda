"""A Hugging Face token for the private model repositories (pipeline D107).

Both classifiers live in private repositories, owned by different accounts, so each download
has its own variable: $HF_TOKEN_DOCS for the document model (download.py) and $HF_TOKEN_WEB for
the web and paste model (web_download.py). If that variable is set, its token is used. If not,
the download runs with no explicit token, so huggingface_hub uses $HF_TOKEN or a saved
`hf auth login` if there is one. If Hugging Face refuses (no token, a wrong one, or one without
access) and stdin is a terminal, the user is asked for a token with hidden input and the download
is retried once. The token is only passed to huggingface_hub for this run: it is never printed,
logged or saved.
"""
from __future__ import annotations

import getpass
import os
import sys
from typing import Callable, TypeVar

T = TypeVar("T")


def no_access(exc: BaseException) -> bool:
    """Hugging Face refused us: no token, a wrong one, or one without access to the private repo."""
    from huggingface_hub.errors import GatedRepoError, HfHubHTTPError, RepositoryNotFoundError
    if isinstance(exc, (RepositoryNotFoundError, GatedRepoError)):
        return True
    response = getattr(exc, "response", None)
    return isinstance(exc, HfHubHTTPError) and getattr(response, "status_code", None) in (401, 403)


def ask_token(repo: str) -> str | None:
    """Ask for a Hugging Face token on the terminal (hidden); None when there is no terminal."""
    if not sys.stdin.isatty():
        return None
    print(f"{repo} is a private Hugging Face repository; a token with read access is needed.",
          file=sys.stderr)
    token = getpass.getpass("Hugging Face token (input hidden): ").strip()
    return token or None


class TokenSession:
    """Runs fetches for one repo, asking for a token at most once, then reusing it.

    `env` names this repo's own token variable (used first when set); `ask` returns a token or
    None, and None (the default) means never ask."""

    def __init__(self, repo: str, ask: Callable[[], str | None] | None = None, env: str | None = None):
        self.repo = repo
        self.ask = ask
        self.env = env
        given = (os.environ.get(env) or "").strip() if env else ""
        self.token: str | None = given or None     # None: $HF_TOKEN or a saved login, if any
        self.source = f"${env}" if given else None   # where self.token came from, for messages

    def _hint(self) -> str:
        names = f"{self.env} (or HF_TOKEN)" if self.env else "HF_TOKEN"
        return f"set {names} to a token that can read it, or run this in a terminal to be asked"

    def run(self, fetch: Callable[[str | None], T]) -> T:
        try:
            return fetch(self.token)
        except Exception as exc:
            if not no_access(exc):
                raise
            if self.token is not None:
                raise RuntimeError(f"the Hugging Face token from {self.source} cannot read {self.repo}") from None
            if self.ask is None:
                raise RuntimeError(f"Hugging Face refused {self.repo}: it is private; {self._hint()}") from None
            self.token = self.ask()
            if not self.token:
                raise RuntimeError(f"no Hugging Face token given; {self.repo} is private") from None
            self.source = "the terminal"
        try:
            return fetch(self.token)
        except Exception as exc:
            if no_access(exc):
                raise RuntimeError(f"the Hugging Face token from {self.source} cannot read {self.repo}") from None
            raise
