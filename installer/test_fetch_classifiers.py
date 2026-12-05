import runpy
from pathlib import Path

import pytest

pytestmark = pytest.mark.unit


@pytest.mark.regression("policy-engine D251")
@pytest.mark.parametrize("mode", ["cache", "prompt", "rejected", "anonymous"])
def test_build_classifiers_share_one_credential(tmp_path, monkeypatch, mode):
    fetch = runpy.run_path(str(Path(__file__).with_name("fetch-classifiers.py")))["fetch_classifiers"]
    module = fetch.__globals__
    observed, prompts = [], []
    monkeypatch.delenv("HF_TOKEN", raising=False)

    class Denied(Exception):
        pass

    def download(repo, name, **kwargs):
        token = kwargs["token"]
        observed.append((repo, token))
        if not token or (mode == "rejected" and repo == module["web"].REPO):
            raise Denied
        return tmp_path / name

    def ensure(folder, download):
        if mode != "cache":
            download("model.onnx", folder)

    def prompt(repo):
        prompts.append(repo)
        return "fixture-token"

    monkeypatch.setitem(module, "get_token", lambda: None)
    monkeypatch.setitem(module, "hf_hub_download", download)
    monkeypatch.setitem(module, "ask_token", prompt)
    monkeypatch.setitem(module, "no_access", lambda exc: isinstance(exc, Denied))
    monkeypatch.setattr(module["document"], "ensure_model", ensure)
    monkeypatch.setattr(module["web"], "ensure_model", ensure)

    if mode == "rejected":
        with pytest.raises(RuntimeError, match=module["web"].REPO):
            fetch(tmp_path)
    elif mode == "anonymous":
        monkeypatch.setenv("HF_TOKEN", "fixture-token")
        with pytest.raises(RuntimeError, match="anonymous access"):
            fetch(tmp_path, anonymous=True)
    else:
        fetch(tmp_path)
    assert len(prompts) == (1 if mode in {"prompt", "rejected"} else 0)
    assert [token for _, token in observed] == {
        "cache": [], "anonymous": [False],
        "prompt": [False, "fixture-token", "fixture-token"],
        "rejected": [False, "fixture-token", "fixture-token"],
    }[mode]
