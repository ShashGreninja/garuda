"""The Hugging Face token for the private model repositories (pipeline D108). No network."""
import hashlib
from pathlib import Path

import httpx
import pytest
import huggingface_hub
from huggingface_hub.errors import HfHubHTTPError, LocalEntryNotFoundError, RepositoryNotFoundError

from pipeline.injection import download, hf_token, web_download
from pipeline.injection.hf_token import TokenSession

pytestmark = pytest.mark.unit


def _http(cls, status):
    return cls(f"{status}", response=httpx.Response(status, request=httpx.Request("GET", "https://huggingface.co")))


def _hub(good="secret", fail=None):
    """A fake fetch: only `good` can read; `fail` is raised for anything else (default 401)."""
    seen = []

    def fetch(tok):
        seen.append(tok)
        if tok != good:
            raise fail or _http(HfHubHTTPError, 401)
        return "ok"
    return fetch, seen


def test_access_errors_are_recognised_and_others_are_not():
    assert hf_token.no_access(_http(HfHubHTTPError, 401))
    assert hf_token.no_access(_http(HfHubHTTPError, 403))
    assert hf_token.no_access(_http(RepositoryNotFoundError, 404))
    assert not hf_token.no_access(_http(HfHubHTTPError, 500))
    assert not hf_token.no_access(OSError("disk full"))


def test_a_working_saved_login_is_used_and_nobody_is_asked():
    asked = []
    hub = TokenSession("o/r", lambda: asked.append(1) or "secret")
    assert hub.run(lambda tok: "ok") == "ok" and asked == []


def test_a_refusal_asks_once_and_the_token_is_reused():
    fetch, seen = _hub()
    asked = []
    hub = TokenSession("o/r", lambda: asked.append(1) or "secret")
    assert hub.run(fetch) == "ok" and hub.run(fetch) == "ok"
    assert seen == [None, "secret", "secret"] and asked == [1]


@pytest.mark.parametrize("ask, message", [
    (None, "set HF_TOKEN"),                       # not a terminal: never asks
    (lambda: None, "no Hugging Face token given"),
    (lambda: "wrong", "cannot read o/r"),
])
def test_no_usable_token_stops_with_a_message_that_holds_no_token(ask, message):
    fetch, _ = _hub()
    with pytest.raises(RuntimeError, match=message) as err:
        TokenSession("o/r", ask).run(fetch)
    assert "wrong" not in str(err.value) and "secret" not in str(err.value)


def test_other_errors_pass_through_unchanged():
    fetch, seen = _hub(fail=OSError("disk full"))
    with pytest.raises(OSError):
        TokenSession("o/r", lambda: "secret").run(fetch)
    assert seen == [None]                          # not an access problem: nobody is asked


def test_without_a_terminal_nobody_is_asked(monkeypatch):
    monkeypatch.setattr(hf_token.sys.stdin, "isatty", lambda: False)
    monkeypatch.setattr(hf_token.getpass, "getpass", lambda *_: pytest.fail("asked without a terminal"))
    assert hf_token.ask_token("o/r") is None


def test_the_document_model_download_asks_for_a_token_when_refused(tmp_path, monkeypatch):
    monkeypatch.delenv("HF_TOKEN_DOCS", raising=False)
    tokens = []

    def hf_hub_download(repo, filename, revision, local_dir, token=None):
        tokens.append(token)
        if token != "secret":
            raise _http(RepositoryNotFoundError, 401)
        out = Path(local_dir) / filename
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text("x")
        return str(out)
    monkeypatch.setattr(huggingface_hub, "hf_hub_download", hf_hub_download)
    pins = {n: hashlib.sha256(b"x").hexdigest() for n in download.NEEDED}
    assert download.ensure_model(tmp_path, repo="o/r", revision="abc", sha256=pins, token=lambda: "secret") == tmp_path
    assert tokens[:2] == [None, "secret"] and set(tokens[2:]) == {"secret"}   # asked once, then reused


def test_each_repo_uses_its_own_variable_first(monkeypatch):
    monkeypatch.setenv("HF_TOKEN_DOCS", " secret\n")
    fetch, seen = _hub()
    asked = []
    assert TokenSession("o/r", lambda: asked.append(1), env="HF_TOKEN_DOCS").run(fetch) == "ok"
    assert seen == ["secret"] and asked == []                # stripped, used at once, nobody asked


def test_a_refused_own_variable_names_it_and_does_not_ask(monkeypatch):
    monkeypatch.setenv("HF_TOKEN_WEB", "wrong")
    fetch, _ = _hub()
    with pytest.raises(RuntimeError, match=r"from \$HF_TOKEN_WEB cannot read o/r") as err:
        TokenSession("o/r", lambda: pytest.fail("asked"), env="HF_TOKEN_WEB").run(fetch)
    assert "wrong" not in str(err.value)


def test_an_unset_own_variable_falls_back_and_the_hint_names_it(monkeypatch):
    monkeypatch.delenv("HF_TOKEN_DOCS", raising=False)
    fetch, seen = _hub()
    with pytest.raises(RuntimeError, match=r"set HF_TOKEN_DOCS \(or HF_TOKEN\)"):
        TokenSession("o/r", None, env="HF_TOKEN_DOCS").run(fetch)
    assert seen == [None]                                    # None: huggingface_hub's own HF_TOKEN or login


def test_the_two_downloads_use_different_variables():
    assert (download.TOKEN_ENV, web_download.TOKEN_ENV) == ("HF_TOKEN_DOCS", "HF_TOKEN_WEB")


@pytest.mark.regression("pipeline D135")
@pytest.mark.parametrize("module", [download, web_download])
def test_installer_downloads_public_models_anonymously_and_reuses_verified_files(
    module, tmp_path, monkeypatch,
):
    monkeypatch.setenv(module.TOKEN_ENV, "unused-token")
    monkeypatch.setattr(huggingface_hub, "get_token", lambda: pytest.fail("looked up credentials"))
    requests = []

    def fetch(repo, filename, revision, local_dir, token):
        assert token is False
        requests.append(filename)
        path = local_dir / filename
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"model fixture")
        return path

    monkeypatch.setattr(huggingface_hub, "hf_hub_download", fetch)
    pins = {name: hashlib.sha256(b"model fixture").hexdigest() for name in module.NEEDED}
    for _ in range(2):
        module.ensure_model(tmp_path, repo="o/r", revision="abc", sha256=pins,
                            token=lambda: pytest.fail("prompted for a token"), anonymous_first=True)
    assert len(requests) == len(module.NEEDED)


@pytest.mark.regression("pipeline D135")
def test_installer_tries_saved_credentials_before_prompting_after_denial(monkeypatch):
    monkeypatch.setenv("HF_TOKEN_DOCS", "model-token")
    monkeypatch.setattr(huggingface_hub, "get_token", lambda: "saved-token")
    fetch, seen = _hub(good="typed-token")
    asked = []
    hub = TokenSession("o/r", lambda: asked.append(True) or "typed-token",
                       env="HF_TOKEN_DOCS", anonymous_first=True)
    assert hub.run(fetch) == "ok"
    assert hub.run(fetch) == "ok"
    assert seen == [False, "model-token", "saved-token", "typed-token", "typed-token"]
    assert asked == [True]


@pytest.mark.regression("pipeline D135")
def test_installer_reuses_a_valid_saved_login_without_prompting(monkeypatch):
    monkeypatch.setattr(huggingface_hub, "get_token", lambda: "saved-token")
    fetch, seen = _hub(good="saved-token")
    hub = TokenSession("o/r", lambda: pytest.fail("prompted for a token"), anonymous_first=True)
    assert hub.run(fetch) == "ok"
    assert seen == [False, "saved-token"]


@pytest.mark.regression("pipeline D135")
@pytest.mark.parametrize("failure", [
    httpx.ConnectError("unreachable"),
    _http(HfHubHTTPError, 503),
])
def test_installer_reports_a_wrapped_network_failure_without_prompting(failure):
    def fetch(token):
        assert token is False
        raise LocalEntryNotFoundError("cache miss") from failure

    hub = TokenSession("o/r", lambda: pytest.fail("prompted for a token"), anonymous_first=True)
    with pytest.raises(RuntimeError, match="Network error downloading o/r"):
        hub.run(fetch)


@pytest.mark.regression("pipeline D135")
def test_installer_checks_for_authentication_when_the_hub_wraps_a_forbidden_response(monkeypatch):
    monkeypatch.setattr(huggingface_hub, "get_token", lambda: None)

    def fetch(token):
        if token is False:
            raise LocalEntryNotFoundError("cache miss") from _http(HfHubHTTPError, 403)
        assert token == "typed-token"
        return "ok"

    assert TokenSession("o/r", lambda: "typed-token", anonymous_first=True).run(fetch) == "ok"
