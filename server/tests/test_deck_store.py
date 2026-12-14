"""The deck folder on disk: where review state lives and that a re-save keeps it."""
from __future__ import annotations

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
