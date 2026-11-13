"""Installing the pinned fine-tuned model (pipeline/injection/download.py, DECISIONS D35). No network."""
import hashlib
import json

import pytest

from pipeline.injection import download

GOOD, BAD = b"v3 weights", b"tampered weights"


def fake_hub(weights: bytes, calls: list):
    def snapshot_download(repo, revision, local_dir, allow_patterns):
        calls.append((repo, revision))
        local_dir.mkdir(parents=True)
        (local_dir / "config.json").write_text("{}", encoding="utf-8")
        (local_dir / "model.safetensors").write_bytes(weights)
        (local_dir / "training_meta.json").write_text(
            json.dumps({"mask_mode": "ocr", "weights_sha256": hashlib.sha256(weights).hexdigest()}), encoding="utf-8")
        (local_dir / ".cache").mkdir()
        return str(local_dir)
    return snapshot_download


@pytest.fixture
def pinned(monkeypatch):
    monkeypatch.setattr(download, "FINE_TUNED_REPO", "team/injection-classifier")
    monkeypatch.setattr(download, "FINE_TUNED_REVISION", "a" * 40)
    monkeypatch.setattr(download, "FINE_TUNED_SHA256", hashlib.sha256(GOOD).hexdigest())


def test_nothing_pinned_is_refused(monkeypatch, tmp_path):
    monkeypatch.setattr(download, "FINE_TUNED_REPO", "")
    with pytest.raises(SystemExit, match="--base"):
        download.install_fine_tuned(tmp_path / "injection")


def test_pinned_model_is_downloaded_verified_and_installed(pinned, monkeypatch, tmp_path):
    calls = []
    monkeypatch.setattr(download, "snapshot_download", fake_hub(GOOD, calls))
    dest = tmp_path / "injection"
    download.install_fine_tuned(dest)
    assert calls == [("team/injection-classifier", "a" * 40)]
    assert (dest / "model.safetensors").read_bytes() == GOOD and not (dest / ".cache").exists()
    assert not (tmp_path / "injection.partial").exists()
    assert "already installed" in download.install_fine_tuned(dest)   # second run: no download
    assert len(calls) == 1


def test_weights_that_do_not_match_the_pin_are_not_installed(pinned, monkeypatch, tmp_path):
    monkeypatch.setattr(download, "snapshot_download", fake_hub(BAD, []))
    dest = tmp_path / "injection"
    with pytest.raises(SystemExit, match="pinned hash"):
        download.install_fine_tuned(dest)
    assert not dest.exists() and not (tmp_path / "injection.partial").exists()


def test_a_different_local_model_is_kept_unless_forced(pinned, monkeypatch, tmp_path):
    dest = tmp_path / "injection"
    dest.mkdir()
    (dest / "model.safetensors").write_bytes(b"someone's experiment")
    monkeypatch.setattr(download, "snapshot_download", fake_hub(GOOD, []))
    with pytest.raises(SystemExit, match="--force"):
        download.install_fine_tuned(dest)
    assert (dest / "model.safetensors").read_bytes() == b"someone's experiment"
    download.install_fine_tuned(dest, force=True)
    assert (dest / "model.safetensors").read_bytes() == GOOD
