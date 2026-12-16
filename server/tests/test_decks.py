"""The deck exam queue: subdecks, random order, retries and the score."""
from __future__ import annotations

import random

from socra_server.domain.decks import MAX_ASKS, MAX_DRAWS, RETRY_GAP, Card, Deck, DeckExam


def _deck(*paths: str) -> Deck:
    return Deck(id="0" * 16, name="d", cards=tuple(
        Card(id=str(i), deck=path, question=f"Q{i}", answer=f"A{i}") for i, path in enumerate(paths)
    ))


def _drain(exam: DeckExam, verdict: str = "correct") -> list[str]:
    asked = []
    while (drawn := exam.next()) is not None:
        asked.append(drawn[0].id)
        exam.grade(drawn[0].id, verdict)
    return asked


def test_subdecks_count_their_own_cards_and_every_deck_below():
    deck = _deck("A::B", "A::B::C", "A::D", "E")

    assert deck.subdecks() == [("A", 3), ("A::B", 2), ("A::B::C", 1), ("A::D", 1), ("E", 1)]


def test_a_subdeck_includes_its_descendants_without_case_and_not_its_namesakes():
    deck = _deck("A::B", "A::B::C", "A::Bx", "E")

    assert [c.deck for c in deck.cards_in("a::b")] == ["A::B", "A::B::C"]
    assert len(deck.cards_in("")) == 4
    assert deck.cards_in("Z") is None


def test_cards_come_in_a_random_order_fixed_by_the_generator():
    deck = _deck(*["A"] * 8)

    first = _drain(DeckExam(deck, deck.cards, random.Random(7)))
    again = _drain(DeckExam(deck, deck.cards, random.Random(7)))

    assert sorted(first) == [str(i) for i in range(8)]
    assert first == again
    assert first != [str(i) for i in range(8)]


def test_a_missed_card_comes_back_after_the_retry_gap():
    deck = _deck(*["A"] * 6)
    exam = DeckExam(deck, deck.cards, random.Random(1))

    card, position, retry = exam.next()
    assert (position, retry) == (1, False)
    exam.grade(card.id, "incorrect")
    following = []
    for _ in range(RETRY_GAP):
        drawn = exam.next()[0]
        exam.grade(drawn.id, "correct")
        following.append(drawn.id)
    again, position, retry = exam.next()

    assert card.id not in following
    assert again.id == card.id and retry is True and position == RETRY_GAP + 1


def test_a_card_missed_every_time_stops_after_max_asks_and_counts_as_missed():
    deck = _deck("A")
    exam = DeckExam(deck, deck.cards, random.Random(0))

    asked = _drain(exam, "partial")

    assert asked == ["0"] * MAX_ASKS
    score = exam.score()
    assert score["partial"] == 1 and score["correct"] == 0
    assert score["missed"] == [{"card": "0", "question": "Q0"}]


def test_only_a_drawn_ungraded_card_accepts_a_verdict():
    deck = _deck("A", "A")
    exam = DeckExam(deck, deck.cards, random.Random(0))

    card = exam.next()[0]
    other = next(c for c in deck.cards if c.id != card.id)

    assert "not drawn" in exam.grade(other.id, "incorrect")
    assert "not in this exam" in exam.grade("99", "correct")
    assert "verdict" in exam.grade(card.id, "maybe")
    assert exam.grade(card.id, "incorrect").startswith("Graded")
    assert "already graded" in exam.grade(card.id, "incorrect")
    assert exam.remaining == 2


def test_the_score_counts_each_card_by_its_last_verdict():
    deck = _deck("A", "A", "A")
    exam = DeckExam(deck, deck.cards, random.Random(3))

    first = exam.next()[0]
    exam.grade(first.id, "incorrect")
    second = exam.next()[0]
    exam.grade(second.id, "correct")
    exam.next()  # drawn and never graded: skipped
    retried = exam.next(skip=True)[0]
    exam.grade(retried.id, "correct")

    assert retried.id == first.id
    assert exam.next() is None
    assert {k: v for k, v in exam.score().items() if k != "missed"} == {
        "total": 3, "correct": 2, "partial": 0, "incorrect": 0, "ungraded": 1,
    }


def test_drawing_again_before_grading_puts_the_ungraded_card_back_at_the_end():
    deck = _deck("A", "A", "A")
    exam = DeckExam(deck, deck.cards, random.Random(2))

    skipped = exam.next()[0]
    second = exam.next()[0]  # the user interrupted; the agent drew again without grading
    exam.grade(second.id, "correct")

    rest = []
    while (drawn := exam.next()) is not None:
        rest.append(drawn)
        exam.grade(drawn[0].id, "correct")

    assert rest[-1][0].id == skipped.id and rest[-1][2] is True


def test_skip_drops_the_ungraded_card_for_good():
    deck = _deck("A", "A")
    exam = DeckExam(deck, deck.cards, random.Random(2))

    dropped = exam.next()[0]
    kept = exam.next(skip=True)[0]
    exam.grade(kept.id, "correct")

    assert exam.next() is None
    assert dropped.id != kept.id and exam.score()["ungraded"] == 1


def test_a_given_order_is_asked_as_it_is_and_never_shuffled():
    deck = _deck(*["A"] * 6)
    order = ["4", "1", "5", "0", "3", "2"]

    assert _drain(DeckExam(deck, deck.cards, random.Random(7), order=order)) == order


def test_an_order_must_list_exactly_the_cards_of_the_exam():
    deck = _deck(*["A"] * 3)

    for bad in (["0", "1"], ["0", "1", "2", "2"], ["0", "1", "9"]):
        try:
            DeckExam(deck, deck.cards, random.Random(0), order=bad)
        except ValueError:
            continue
        raise AssertionError(f"order {bad} was accepted")


def test_an_exam_tells_whether_a_card_was_graded():
    deck = _deck("A", "A")
    exam = DeckExam(deck, deck.cards, random.Random(0), order=["0", "1"])
    card = exam.next()[0]

    assert not exam.was_graded(card.id)
    exam.grade(card.id, "incorrect")
    assert exam.was_graded(card.id) and not exam.was_graded("1")


# --- Review findings (#154), second round --------------------------------------------------------

def test_a_card_whose_answer_has_no_text_cannot_be_graded():
    deck = Deck(id="0" * 16, name="d", cards=(
        Card(id="1", deck="A", question="Which one?", answer="", answer_images=("m0.png",)),
    ))
    exam = DeckExam(deck, deck.cards, random.Random(0))
    exam.next()

    assert "no text" in exam.grade("1", "correct")
    assert exam.score()["ungraded"] == 1 and exam.remaining == 0


def test_a_verdict_for_an_earlier_ask_of_the_card_is_refused():
    deck = _deck("A")
    exam = DeckExam(deck, deck.cards, random.Random(0))

    card = exam.next()[0]
    assert exam.attempt(card.id) == 1
    exam.next()  # drawn again without a verdict: the second ask of the same card
    assert exam.attempt(card.id) == 2

    assert "earlier" in exam.grade(card.id, "correct", attempt=1)
    assert exam.score()["correct"] == 0
    assert exam.grade(card.id, "correct", attempt=2) == "Graded."
    assert exam.grade(card.id, "correct") != "Graded."  # no longer awaiting a verdict


def test_a_verdict_without_an_attempt_grades_the_current_ask():
    deck = _deck("A")
    exam = DeckExam(deck, deck.cards, random.Random(0))
    card = exam.next()[0]
    exam.next()

    assert exam.grade(card.id, "correct") == "Graded."


def test_the_subdeck_index_is_computed_once_per_deck(monkeypatch):
    from socra_server.domain import decks

    calls = []
    real = decks._subdeck_counts
    monkeypatch.setattr(decks, "_subdeck_counts", lambda cards: calls.append(1) or real(cards))
    deck = _deck("A::B", "A::C")

    first, second = deck.subdecks(), deck.subdecks()

    assert first == second == [("A", 2), ("A::B", 1), ("A::C", 1)]
    assert len(calls) == 1


def test_an_attempt_number_from_one_exam_is_refused_by_the_next_exam_of_a_session():
    import itertools

    deck = _deck("A")
    tickets = itertools.count(1)
    old = DeckExam(deck, deck.cards, random.Random(0), tickets)
    held = old.attempt(old.next()[0].id)
    new = DeckExam(deck, deck.cards, random.Random(0), tickets)
    current = new.attempt(new.next()[0].id)

    assert current != held
    assert "earlier" in new.grade("0", "correct", attempt=held)
    assert new.score()["correct"] == 0
    assert new.grade("0", "correct", attempt=current) == "Graded."


# --- Review findings (#154), third round ---------------------------------------------------------

def test_a_skip_for_an_earlier_draw_is_refused_and_changes_nothing():
    deck = _deck("A", "A")
    exam = DeckExam(deck, deck.cards, random.Random(2))
    first, _, _ = exam.next()
    stale = exam.attempt(first.id)
    exam.grade(first.id, "correct")
    second = exam.next()[0]

    assert "earlier" in exam.skip_refusal(stale)
    assert exam.skip_refusal(exam.attempt(second.id)) is None
    # Nothing changed: the card pending now is still pending and can be graded.
    assert exam.grade(second.id, "correct") == "Graded."


def test_a_skip_with_no_attempt_drops_whatever_is_pending():
    deck = _deck("A", "A")
    exam = DeckExam(deck, deck.cards, random.Random(2))
    dropped = exam.next()[0]

    assert exam.skip_refusal(None) is None
    kept = exam.next(skip=True)[0]
    exam.grade(kept.id, "correct")
    assert exam.next() is None and exam.score()["ungraded"] == 1 and dropped.id != kept.id


def test_a_card_interrupted_on_its_last_graded_ask_still_comes_back():
    deck = _deck("A")
    exam = DeckExam(deck, deck.cards, random.Random(0))
    for _ in range(MAX_ASKS - 1):
        exam.next()
        exam.grade("0", "incorrect")
    exam.next()  # the last allowed ask, interrupted before it was graded

    again = exam.next()

    assert again is not None and again[0].id == "0" and again[2] is True
    assert "will not come back" in exam.grade("0", "incorrect")
    assert exam.next() is None


def test_a_card_that_is_never_graded_is_still_given_up_on():
    deck = _deck("A")
    exam = DeckExam(deck, deck.cards, random.Random(0))

    draws = 0
    while exam.next() is not None:
        draws += 1
        assert draws < 100

    assert draws == MAX_DRAWS and exam.score()["ungraded"] == 1


def test_a_card_graded_wrong_on_its_last_draw_does_not_come_back():
    deck = _deck("A")
    exam = DeckExam(deck, deck.cards, random.Random(0))
    for _ in range(MAX_DRAWS - 1):
        assert exam.next() is not None
    drawn = exam.next()
    assert drawn is not None

    exam.grade(drawn[0].id, "incorrect")

    assert exam.next() is None
