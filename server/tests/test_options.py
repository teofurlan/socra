"""Spoken option matching: ordinals, whole-option text and fuzzy matches, never a guess."""
from __future__ import annotations

import pytest

from socra_server.domain.options import match_option

YES_NO = ["Yes", "No"]
FLOW = ["Merge now", "Wait for review", "Close the pull request"]


@pytest.mark.parametrize(
    "transcript, expected",
    [
        ("la primera", "Merge now"),
        ("primero", "Merge now"),
        ("uno", "Merge now"),
        ("la uno", "Merge now"),
        ("1", "Merge now"),
        ("la opción dos", "Wait for review"),
        ("segunda", "Wait for review"),
        ("la tercera.", "Close the pull request"),
        ("tres", "Close the pull request"),
        ("first", "Merge now"),
        ("the second", "Wait for review"),
        ("option two", "Wait for review"),
        ("Third", "Close the pull request"),
        ("number 3", "Close the pull request"),
    ],
)
def test_ordinals_pick_the_option_by_position(transcript, expected):
    assert match_option(transcript, FLOW) == expected


def test_ordinal_out_of_range_matches_nothing():
    assert match_option("la quinta", FLOW) is None
    assert match_option("five", FLOW) is None


def test_ordinal_inside_a_longer_sentence_is_not_a_pick():
    assert match_option("no sé, dame dos minutos para pensarlo", FLOW) is None


@pytest.mark.parametrize(
    "transcript, expected",
    [
        ("yes", "Yes"),
        ("Sí, no, yes!", None),
        ("no", "No"),
        ("No, gracias.", "No"),
        ("merge now please", "Merge now"),
        ("Merge now!", "Merge now"),
        ("wait for review", "Wait for review"),
        ("cerrá el close the pull request", "Close the pull request"),
    ],
)
def test_whole_option_text_matches_on_word_boundaries(transcript, expected):
    options = YES_NO if expected in (None, "Yes", "No") else FLOW
    assert match_option(transcript, options) == expected


def test_a_short_option_does_not_match_inside_another_word():
    assert match_option("nomás", YES_NO) is None
    assert match_option("yesterday", YES_NO) is None


def test_accents_and_case_are_ignored():
    assert match_option("SÍ", ["Sí", "No"]) == "Sí"
    assert match_option("si", ["Sí", "No"]) == "Sí"
    assert match_option("Opción Uno", ["Aceptar", "Rechazar"]) == "Aceptar"


def test_close_fuzzy_match_of_the_whole_transcript_picks_the_option():
    assert match_option("merge no", ["Merge now", "Wait"]) == "Merge now"
    assert match_option("wait for reviews", FLOW) == "Wait for review"


def test_unrelated_speech_matches_nothing():
    assert match_option("I need to think about it", FLOW) is None
    assert match_option("", FLOW) is None
    assert match_option("   ", FLOW) is None
    assert match_option("yes", []) is None


def test_two_options_in_one_answer_is_ambiguous():
    assert match_option("yes or no", YES_NO) is None
    assert match_option("merge now or wait for review", FLOW) is None


def test_text_and_ordinal_that_disagree_are_ambiguous():
    assert match_option("one", ["Two", "One"]) is None


def test_text_and_ordinal_that_agree_are_one_match():
    assert match_option("one", ["One", "Two"]) == "One"


def test_exact_option_beats_shorter_option_contained_in_it():
    assert match_option("yes but later", ["Yes", "Yes, but later"]) == "Yes, but later"
    assert match_option("no not yet", ["No", "No, not yet"]) == "No, not yet"
    assert match_option("yes", ["Yes", "Yes, but later"]) == "Yes"


def test_short_options_do_not_fuzzy_match():
    for spoken in ("now", "not", "nope"):
        assert match_option(spoken, ["No", "Yes"]) is None
    assert match_option("no", ["No", "Yes"]) == "No"
