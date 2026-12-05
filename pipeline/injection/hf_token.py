"""A Hugging Face token for the private model repositories (pipeline D108).

Both classifiers live in private repositories, owned by different accounts, so each download
has its own variable: $HF_TOKEN_DOCS for the document model (download.py) and $HF_TOKEN_WEB for
the web and paste model (web_download.py). If that variable is set, its token is used. If not,
the download runs with no explicit token, so huggingface_hub uses $HF_TOKEN or a saved
`hf auth login` if there is one. If Hugging Face refuses (no token, a wrong one, or one without
access) and stdin is a terminal, the user is asked for a token with hidden input and the download
is retried once. The token is only passed to huggingface_hub for this run: it is never printed,
logged or saved.

The macOS installer uses anonymous-first mode. It sends credentials only after the Hub
denies anonymous access.
"""
from __future__ import annotations

import getpass
import os
import sys
from typing import Callable, Iterator, Literal, TypeVar

T = TypeVar("T")
HubToken = str | Literal[False] | None


def no_access(exc: BaseException) -> bool:
    """Hugging Face refused us: no token, a wrong one, or one without access to the private repo."""
    from huggingface_hub.errors import GatedRepoError, HfHubHTTPError, RepositoryNotFoundError
    if isinstance(exc, (RepositoryNotFoundError, GatedRepoError)):
        return True
    response = getattr(exc, "response", None)
    return isinstance(exc, HfHubHTTPError) and getattr(response, "status_code", None) in (401, 403)


def _hub_failure(exc: BaseException) -> str | None:
    """The Hub may wrap a failed metadata request in a cache-miss exception."""
    from httpx import TransportError
    from huggingface_hub.errors import HfHubHTTPError, OfflineModeIsEnabled

    error: BaseException | None = exc
    while error is not None:
        if no_access(error):
            return "access"
        if isinstance(error, (TransportError, OfflineModeIsEnabled)):
            return "network"
        if isinstance(error, HfHubHTTPError):
            status = error.response.status_code
            if status in (408, 429) or status >= 500:
                return "network"
        error = error.__cause__
    return None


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

    def __init__(self, repo: str, ask: Callable[[], str | None] | None = None, env: str | None = None,
                 *, anonymous_first: bool = False):
        self.repo = repo
        self.ask = ask
        self.env = env
        given = (os.environ.get(env) or "").strip() if env else ""
        self.explicit_token = given
        self.anonymous_first = anonymous_first
        self.token: HubToken = False if anonymous_first else given or None
        self.source = f"${env}" if given and not anonymous_first else None

    def _hint(self) -> str:
        names = f"{self.env} (or HF_TOKEN)" if self.env else "HF_TOKEN"
        return f"set {names} to a token that can read it, or run this in a terminal to be asked"

    def _public_attempts(self) -> Iterator[tuple[HubToken, str | None]]:
        yield self.token, self.source
        if self.token is False:
            if self.explicit_token:
                yield self.explicit_token, f"${self.env}"
            from huggingface_hub import get_token

            saved = get_token()
            if saved and saved != self.explicit_token:
                yield saved, "HF_TOKEN or the saved login"
        if self.ask is not None and self.source != "the terminal":
            entered = self.ask()
            if entered:
                yield entered, "the terminal"

    def _run_public_first(self, fetch: Callable[[HubToken], T]) -> T:
        for token, source in self._public_attempts():
            try:
                result = fetch(token)
            except Exception as exc:
                failure = _hub_failure(exc)
                if failure == "network":
                    raise RuntimeError(f"Network error downloading {self.repo} from Hugging Face. "
                                       "Check your connection and retry.") from None
                if failure != "access":
                    raise
            else:
                self.token, self.source = token, source
                return result
        raise RuntimeError(f"Hugging Face denied access to {self.repo}; {self._hint()}")

    def run(self, fetch: Callable[[HubToken], T]) -> T:
        if self.anonymous_first:
            return self._run_public_first(fetch)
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
