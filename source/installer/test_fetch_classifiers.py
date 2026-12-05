import runpy
from pathlib import Path

import pytest

pytestmark = pytest.mark.unit


def _load(monkeypatch, download):
    fetch = runpy.run_path(str(Path(__file__).with_name("fetch-classifiers.py")))["fetch_classifiers"]
    module = fetch.__globals__
    monkeypatch.setitem(module, "hf_hub_download", download)

    def ensure(folder, download):
        download("model.onnx", folder)
    monkeypatch.setattr(module["document"], "ensure_model", ensure)
    monkeypatch.setattr(module["web"], "ensure_model", ensure)
    return fetch, module


@pytest.mark.regression("policy-engine D269", "policy-engine D273")
def test_both_classifiers_download_anonymously(tmp_path, monkeypatch):
    monkeypatch.setenv("HF_TOKEN", "must-not-be-sent")
    observed = []

    def download(repo, name, **kwargs):
        observed.append((repo, kwargs["token"]))
        return tmp_path / name
    fetch, module = _load(monkeypatch, download)
    fetch(tmp_path)
    assert observed == [(module["document"].MODEL, False), (module["web"].REPO, False)]


@pytest.mark.regression("policy-engine D273")
def test_a_failed_download_names_the_repository(tmp_path, monkeypatch):
    def download(repo, name, **kwargs):
        raise OSError("network down")
    fetch, module = _load(monkeypatch, download)
    with pytest.raises(RuntimeError, match=f"{module['document'].MODEL}: classifier download failed"):
        fetch(tmp_path)
