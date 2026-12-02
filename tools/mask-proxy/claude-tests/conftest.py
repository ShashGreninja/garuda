"""Fixtures shared by the mask proxy tests."""

from __future__ import annotations

import pytest

import testdata  # noqa: F401  (puts this folder on sys.path)


@pytest.fixture()
def m(tmp_path, monkeypatch):
    """A Masker with its own table and words file in a temporary folder."""
    from masker import Masker, Table, Words

    words = tmp_path / "words.txt"
    words.write_text("Rahul Sharma\n# a comment\nShashwat\n")
    monkeypatch.setenv("MASK_NOTE", "1")
    return Masker(table=Table(tmp_path / "table.json"), words=Words(words), ner=False)
