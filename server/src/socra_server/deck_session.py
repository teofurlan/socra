"""The deck tools of an exam session: import an Anki package, start an exam on it, draw cards.

Every method returns JSON text for the agent. Importing reads and stores the package in a
worker thread; the exam itself (order, retries, score) lives in ``domain.decks.DeckExam``.
"""
from __future__ import annotations

import asyncio
import hashlib
import json
import random
from pathlib import Path

from socra_server.adapters.anki_package import AnkiPackageError, read_apkg
from socra_server.adapters.deck_store import DeckStore
from socra_server.domain.decks import Deck, DeckExam

MAX_PACKAGE_BYTES = 512 * 1024 * 1024
MAX_SUBDECKS_LISTED = 60


def _reply(status: str, **fields: object) -> str:
    return json.dumps({"status": status, **fields}, ensure_ascii=False)


def _error(message: str) -> str:
    return _reply("error", message=message)


def _deck_id(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for chunk in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()[:16]


class DeckSession:
    def __init__(self, store: DeckStore | None = None, rng: random.Random | None = None) -> None:
        self.store = store or DeckStore()
        self._rng = rng or random.Random()
        self._exam: DeckExam | None = None

    def reset(self) -> None:
        """Forget the exam in progress (a new session starts without one)."""
        self._exam = None

    async def import_deck(self, path: str) -> str:
        source = Path(path.strip().strip('"')).expanduser()
        if source.suffix.lower() != ".apkg":
            return _error("Give the full path of an Anki package, a file ending in .apkg.")
        try:
            return await asyncio.to_thread(self._import, source)
        except AnkiPackageError as exc:
            return _error(str(exc))
        except OSError as exc:
            return _error(f"The deck could not be read or stored: {exc.strerror or exc}")

    def _import(self, source: Path) -> str:
        if not source.is_file():
            return _error(f"No file at {source}.")
        if source.stat().st_size > MAX_PACKAGE_BYTES:
            return _error("The deck is larger than Socra accepts (512 MB).")
        deck_id = _deck_id(source)
        deck = self.store.load(deck_id)
        status = "already_imported"
        if deck is None:
            contents = read_apkg(source)
            if not contents.cards:
                return _error("The deck has no cards Socra can ask.")
            deck = Deck(id=deck_id, name=source.stem, cards=contents.cards, skipped=contents.skipped)
            self.store.save(deck, contents.media)
            status = "imported"
        subdecks = deck.subdecks()
        return _reply(
            status, deck=deck.id, name=deck.name, cards=len(deck.cards), skipped=deck.skipped,
            subdecks=[{"path": path, "cards": count} for path, count in subdecks[:MAX_SUBDECKS_LISTED]],
            more_subdecks=max(0, len(subdecks) - MAX_SUBDECKS_LISTED),
        )

    async def start_deck(self, deck_id: str, subdeck: str = "") -> str:
        deck = await asyncio.to_thread(self.store.load, deck_id.strip())
        if deck is None:
            return _error(f"No imported deck {deck_id!r}; call import_deck with the .apkg path first.")
        cards = deck.cards_in(subdeck)
        if cards is None:
            paths = [path for path, _ in deck.subdecks()][:MAX_SUBDECKS_LISTED]
            return _error(f"The deck has no subdeck {subdeck!r}. Its subdecks: {'; '.join(paths)}.")
        self._exam = DeckExam(deck, cards, self._rng)
        return _reply("started", deck=deck.id, subdeck=subdeck.strip() or None, cards=len(cards))

    async def next_card(self) -> str:
        exam = self._exam
        if exam is None:
            return _reply("no_exam", message="No deck exam is running; call start_deck first.")
        drawn = exam.next()
        if drawn is None:
            return _reply("finished", score=exam.score())
        card, position, retry = drawn
        return _reply(
            "card", card=card.id, position=position, total=exam.total, retry=retry,
            remaining=exam.remaining, deck=card.deck, question=card.question, answer=card.answer,
            question_images=[f"{exam.deck.id}/{name}" for name in card.question_images],
            answer_images=[f"{exam.deck.id}/{name}" for name in card.answer_images],
        )

    def grade(self, card_id: str, verdict: str) -> str:
        if self._exam is None:
            return "No deck exam is running, so the card was not graded."
        return self._exam.grade(card_id.strip(), verdict)
