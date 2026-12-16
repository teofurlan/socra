"""The deck folder on disk: review state, what a card keeps, and how older files load."""
from __future__ import annotations

import json
import threading
from pathlib import Path

import pytest

from socra_server.adapters import deck_store
from socra_server.adapters.deck_store import DeckStore
from socra_server.adapters.review_file import ReviewFile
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


class _AttemptSignal:
    """A stand-in for a ReviewFile's lock that sets an event when someone reaches for the lock."""

    def __init__(self, lock, attempting: threading.Event) -> None:
        self._lock, self._attempting = lock, attempting

    def __enter__(self):
        self._attempting.set()
        return self._lock.__enter__()

    def __exit__(self, *exc):
        return self._lock.__exit__(*exc)


@pytest.mark.parametrize("moment", ["before_removal", "after_removal"])
def test_a_grade_landing_during_a_save_waits_and_is_kept(tmp_path, monkeypatch, moment):
    store = DeckStore(tmp_path)
    store.save(_deck(), {})
    path = store.reviews_path(DECK_ID)
    ReviewFile(path).update("1", {"x": 1})
    errors: list[BaseException] = []
    attempting = threading.Event()
    grader = ReviewFile(path)
    grader._lock = _AttemptSignal(grader._lock, attempting)

    def grade():
        try:
            grader.update("2", {"x": 2})
        except BaseException as exc:  # noqa: BLE001 - reported to the test
            errors.append(exc)

    writer = threading.Thread(target=grade)

    def land_a_grade():
        # Runs inside save's critical section: the grade can only reach for the lock and wait.
        writer.start()
        assert attempting.wait(timeout=10), "the grade never reached for the lock"

    real_rename = Path.rename
    fired = []

    def rename(self, target):
        # Save moves the old folder aside, then moves the staging folder in: the two steps of the swap.
        step = "before_removal" if self.name == DECK_ID else "after_removal" if self.name.endswith(".tmp") else None
        if step == moment and not fired:
            fired.append(True)
            land_a_grade()
        return real_rename(self, target)

    monkeypatch.setattr(Path, "rename", rename)

    store.save(_deck(), {})
    writer.join(timeout=10)

    assert fired and not writer.is_alive()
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


@pytest.fixture
def no_retry_delays(monkeypatch):
    monkeypatch.setattr("socra_server.adapters.preferences_file.RETRY_DELAYS_S", ())


def _store_with_reviews(tmp_path) -> tuple[DeckStore, str]:
    store = DeckStore(tmp_path)
    store.save(_deck(), {})
    store.reviews_path(DECK_ID).write_text('{"1": {"x": 1}}', encoding="utf-8")
    return store, '{"1": {"x": 1}}'


def _leftovers(tmp_path) -> list[str]:
    return sorted(p.name for p in tmp_path.iterdir() if p.name != DECK_ID)


def test_a_failed_rename_into_place_keeps_the_old_deck_and_its_reviews(tmp_path, monkeypatch, no_retry_delays):
    store, reviews = _store_with_reviews(tmp_path)
    real_rename = Path.rename

    def rename(self, target):
        if self.name.startswith(f".{DECK_ID}.") and self.name.endswith(".tmp"):
            raise PermissionError("denied")
        return real_rename(self, target)

    monkeypatch.setattr(Path, "rename", rename)

    with pytest.raises(PermissionError):
        store.save(_deck(), {"m1.png": b"png"})

    assert store.reviews_path(DECK_ID).read_text(encoding="utf-8") == reviews
    assert store.load(DECK_ID) is not None
    assert _leftovers(tmp_path) == []


def test_a_backup_that_cannot_be_removed_does_not_undo_the_save(tmp_path, monkeypatch):
    store, reviews = _store_with_reviews(tmp_path)
    real_rmtree = deck_store.shutil.rmtree

    def rmtree(target, *args, **kwargs):
        if Path(target).name.endswith(".old"):
            raise PermissionError("denied")
        return real_rmtree(target, *args, **kwargs)

    monkeypatch.setattr(deck_store.shutil, "rmtree", rmtree)

    store.save(_deck(), {"m1.png": b"png"})

    assert store.reviews_path(DECK_ID).read_text(encoding="utf-8") == reviews
    assert (tmp_path / DECK_ID / "media" / "m1.png").exists()


def test_a_deck_that_cannot_be_moved_aside_is_left_untouched(tmp_path, monkeypatch, no_retry_delays):
    store, reviews = _store_with_reviews(tmp_path)
    real_rename = Path.rename

    def rename(self, target):
        if self.name == DECK_ID:
            raise PermissionError("denied")
        return real_rename(self, target)

    monkeypatch.setattr(Path, "rename", rename)

    with pytest.raises(PermissionError):
        store.save(_deck(), {})

    assert store.reviews_path(DECK_ID).read_text(encoding="utf-8") == reviews
    assert store.load(DECK_ID) is not None
    assert _leftovers(tmp_path) == []
