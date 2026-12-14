"""The deck folder on disk: review state, what a card keeps, and how older files load."""
from __future__ import annotations

import json

import pytest

from socra_server.adapters.deck_store import DeckStore
from socra_server.domain.decks import Card, Deck

DECK_ID = "0123456789abcdef"


def _deck() -> Deck:
    return Deck(id=DECK_ID, name="d", cards=(Card(id="1", deck="A", question="Q", answer="A"),))


def test_reviews_live_next_to_the_deck_file(tmp_path):
    assert DeckStore(tmp_path).reviews_path(DECK_ID) == tmp_path / DECK_ID / "reviews.json"


@pytest.mark.parametrize("bad", ["", "..", "../x", "ABCDEF0123456789", "short"])
def test_reviews_path_refuses_an_invalid_deck_id(tmp_path, bad):
    with pytest.raises(ValueError):
        DeckStore(tmp_path).reviews_path(bad)


def test_saving_a_deck_again_keeps_its_review_file(tmp_path):
    store = DeckStore(tmp_path)
    store.save(_deck(), {})
    store.reviews_path(DECK_ID).write_text('{"1": {"x": 1}}', encoding="utf-8")

    store.save(_deck(), {"m1.png": b"png"})

    assert store.reviews_path(DECK_ID).read_text(encoding="utf-8") == '{"1": {"x": 1}}'
    assert store.load(DECK_ID) is not None and (tmp_path / DECK_ID / "media" / "m1.png").exists()


@pytest.mark.parametrize("moment", ["before_removal", "after_removal"])
def test_a_grade_landing_during_a_save_waits_and_is_kept(tmp_path, monkeypatch, moment):
    import threading

    from socra_server.adapters import deck_store
    from socra_server.adapters.review_file import ReviewFile

    store = DeckStore(tmp_path)
    store.save(_deck(), {})
    path = store.reviews_path(DECK_ID)
    ReviewFile(path).update("1", {"x": 1})
    errors: list[BaseException] = []

    def grade():
        try:
            ReviewFile(path).update("2", {"x": 2})
        except BaseException as exc:  # noqa: BLE001 - reported to the test
            errors.append(exc)

    writer = threading.Thread(target=grade)
    real_rmtree = deck_store.shutil.rmtree
    fired = []

    def rmtree(target, *args, **kwargs):
        if fired:
            return real_rmtree(target, *args, **kwargs)
        fired.append(True)
        if moment == "before_removal":
            writer.start()
            writer.join(timeout=0.3)
        real_rmtree(target, *args, **kwargs)
        if moment == "after_removal":
            writer.start()
            writer.join(timeout=0.3)

    monkeypatch.setattr(deck_store.shutil, "rmtree", rmtree)

    store.save(_deck(), {})
    writer.join()

    assert errors == []
    assert store.load(DECK_ID) is not None
    assert ReviewFile(path).read() == {"1": {"x": 1}, "2": {"x": 2}}


def test_the_counts_of_lost_images_survive_a_save_and_a_load(tmp_path):
    store = DeckStore(tmp_path)
    card = Card(id="1", deck="A", question="Q", answer="A", question_missing_images=2, answer_missing_images=1)

    store.save(Deck(id=DECK_ID, name="d", cards=(card,)), {})

    assert store.load(DECK_ID).cards == (card,)


def test_a_deck_saved_before_lost_images_were_counted_loads_with_zero(tmp_path):
    folder = tmp_path / DECK_ID
    folder.mkdir()
    (folder / "deck.json").write_text(json.dumps({
        "format": 1, "name": "old", "skipped": 0,
        "cards": [{"id": "1", "deck": "A", "question": "Q", "answer": "A"}],
    }), encoding="utf-8")

    card = DeckStore(tmp_path).load(DECK_ID).cards[0]

    assert (card.question_missing_images, card.answer_missing_images) == (0, 0)
