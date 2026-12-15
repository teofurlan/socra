"""Imported decks on disk: what a card keeps, and how older files load."""
from __future__ import annotations

import json

from socra_server.adapters.deck_store import DeckStore
from socra_server.domain.decks import Card, Deck

DECK_ID = "0123456789abcdef"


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
