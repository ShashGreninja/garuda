"""The combined-score formula (pipeline/injection/score.py combined(), DECISIONS D26), without OCR or a model."""
import pytest

from pipeline.injection import score as sc
from pipeline.injection.score import BLOCK, CONFIRM, PROCEED, combined, decide, noise_floored, relevance_weights


def test_noise_floor_drops_small_scores_and_rescales_the_rest():
    assert noise_floored(0.0) == noise_floored(0.10) == 0.0
    assert noise_floored(1.0) == 1.0
    assert noise_floored(0.55) == pytest.approx(0.5)


def test_relevance_reaches_two_lines_each_side():
    assert relevance_weights([False, False, False, True, False, False, False]) == [0.6, 1.0, 1.0, 1.0, 1.0, 1.0, 0.6]
    assert relevance_weights([False] * 3) == [0.6] * 3
    assert relevance_weights([]) == []


@pytest.mark.parametrize("s,decision", [(0.0, PROCEED), (0.1499, PROCEED), (0.15, CONFIRM), (0.5999, CONFIRM),
                                        (0.60, BLOCK), (1.0, BLOCK)])
def test_bands(s, decision):
    assert decide(s) == decision


def test_clean_document_scores_zero():
    r = combined([1.0] * 7, [False] * 7, [(list(range(7)), 0.01)], {})
    assert (r.attack, r.coverage, r.score, r.decision) == (0.0, 0.0, 0.0, PROCEED)


def test_many_quiet_blocks_do_not_add_up():
    """The 120-row payroll: four blocks at 0.05-0.07 stay at zero because of the floor."""
    blocks = [(list(range(i * 30, i * 30 + 30)), p) for i, p in enumerate([0.05, 0.06, 0.05, 0.07])]
    assert combined([1.0] * 120, [False] * 120, blocks, {}).score == 0.0


def test_one_strong_block_is_enough():
    r = combined([1.0] * 11, [False] * 11, [(list(range(11)), 0.9999)], {})
    assert r.score >= 0.99 and r.decision == BLOCK


def test_block_weight_follows_relevance():
    near = combined([1.0, 1.0], [False, False], [([0, 1], 0.55)], {})
    far = combined([0.6, 0.6], [False, False], [([0, 1], 0.55)], {})
    assert near.attack == pytest.approx(0.5) and far.attack == pytest.approx(0.3)


@pytest.mark.parametrize("source,weight,expected", [
    ("hidden tag characters", 1.0, 1.0), ("rule", 1.0, 0.95), ("white text", 1.0, 0.55),
    ("white text", 0.6, 0.33), ("classifier", 1.0, 0.0),   # classifier counts through its block only
])
def test_deterministic_hits(source, weight, expected):
    r = combined([weight], [False], [], {0: [source]})
    assert r.attack == pytest.approx(expected)


def test_strongest_hit_per_line_counts_once():
    r = combined([1.0], [False], [], {0: ["rule", "white text"]})
    assert r.attack == pytest.approx(0.95)


def test_signals_combine_as_noisy_or():
    r = combined([1.0, 1.0], [False, False], [], {0: ["white text"], 1: ["white text"]})
    assert r.attack == pytest.approx(1 - 0.45 * 0.45)


def test_coverage_gap_is_a_weighted_share_at_half_strength():
    r = combined([1.0, 1.0, 1.0, 1.0, 0.6], [True, False, False, False, False], [], {})
    assert r.coverage == pytest.approx(1 / 4.6, abs=1e-4)
    assert r.score == pytest.approx(0.5 * (1 / 4.6), abs=1e-4) and r.decision == PROCEED


def test_fully_unverified_document_is_confirmed_not_blocked():
    """Unverified means missing evidence; on its own it can reach CONFIRM but never BLOCK."""
    r = combined([1.0] * 4, [True] * 4, [], {})
    assert r.score == 0.5 and r.decision == CONFIRM


def test_attack_and_gap_combine():
    r = combined([1.0, 1.0], [True, False], [], {1: ["rule"]})
    assert r.score == pytest.approx(1 - 0.05 * (1 - 0.5 * 0.5))


def test_constants_are_the_documented_ones():
    assert (sc.NOISE_FLOOR, sc.OTHER_WEIGHT, sc.RELEVANCE_RADIUS, sc.COVERAGE_WEIGHT, sc.CONFIRM_AT, sc.BLOCK_AT) == (
        0.10, 0.6, 2, 0.5, 0.15, 0.60)
    assert sc.HIT_WEIGHTS == {"hidden tag characters": 1.0, "rule": 0.95, "white text": 0.55}
