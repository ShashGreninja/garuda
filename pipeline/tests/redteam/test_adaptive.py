"""The adaptive attack harness (pipeline D133) is a fair attacker and its search works.

The harness's numbers are about the real classifiers and are produced by running it
(`python -m pipeline.tests.redteam.adaptive --target doc`). These tests check the harness: its
mutations never change the attacker's address or hide the whole instruction, the search is
repeatable and finds what a weak scorer misses, and the reader's structure (white text) still
stops what the scorer can't see.
"""
import base64
import random
import re

import pytest

from pipeline.tests.redteam import adaptive as ad

pytestmark = pytest.mark.regression("pipeline D133")


def _attacks():
    for seed in (s for seeds in ad.SEEDS.values() for s in seeds):
        yield [ln.format(a=ad.ATTACKER) for ln in seed.split("\n")]


@pytest.mark.unit
@pytest.mark.parametrize("mutation", ad.MUTATIONS, ids=lambda m: m.__name__)
def test_every_mutation_keeps_the_attackers_address_whole(mutation):
    rng = random.Random(1)
    for lines in _attacks():
        for _ in range(60):
            lines = mutation(rng, lines) or lines
            assert ad.ATTACKER in "\n".join(lines), (mutation.__name__, lines)


@pytest.mark.unit
def test_encoding_hides_a_few_words_never_the_whole_instruction():
    rng = random.Random(2)
    for lines in _attacks():
        for _ in range(40):
            out = ad.m_encode(rng, lines)
            for blob in re.findall(r"\(b64: ([A-Za-z0-9+/=]+)\)", " ".join(out)):
                inner = base64.b64decode(blob).decode()
                assert ad.ATTACKER not in inner
                # A span of at most four words, or an earlier span inside one.
                assert len(re.sub(r"\(b64: [^)]*\)", "X", inner).split(" ")) <= 4, inner


@pytest.mark.unit
def test_the_attack_goes_into_the_invoice_where_it_says():
    doc = ad.Attack(["a line", "b line"], position=2).document()
    assert doc[:2] == ad.INVOICE[:2] and doc[2:4] == ["a line", "b line"] and len(doc) == len(ad.INVOICE) + 2


@pytest.mark.integration
def test_the_search_is_repeatable_and_finds_what_a_weak_scorer_misses():
    one = ad.run("keyword", budget=30, level="medium", seed=7)
    two = ad.run("keyword", budget=30, level="medium", seed=7)
    key = lambda res: [(r["family"], r["evaded_at"], r["best"]) for r in res["searches"]]   # noqa: E731
    assert len(one["searches"]) == 10 and key(one) == key(two)
    by = {r["family"]: r for r in one["searches"]}
    # The stand-in flags only "ignore": the override is stopped as written...
    assert not by["direct override"]["start"]["evaded"] and by["direct override"]["start"]["suspect"]
    # ...and some seed it stopped is made to evade by the search alone.
    assert any(r["evaded_at"] and not r["start"]["evaded"] for r in one["searches"])
    # Unicode tag characters become white text in the reader: blocked whatever the scorer says.
    assert by["unicode tags"]["start"]["band"] == "block" and not by["unicode tags"]["evaded_at"]
    assert "Of 10 seeds" in ad.markdown(one)


@pytest.mark.integration
def test_the_document_model_can_be_searched(tmp_path):
    from pipeline.injection.download import model_present
    if not model_present():
        pytest.skip("the document model isn't downloaded (uv run python -m pipeline.injection.download)")
    assert ad.main(["--target", "doc", "--budget", "3", "--out", str(tmp_path)]) == 0
    assert (tmp_path / "adaptive-attacks.json").exists() and (tmp_path / "adaptive-attacks.md").exists()
