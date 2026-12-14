"""The deck tools of an exam session: import an Anki package, start an exam on it, draw cards.

Every method returns JSON text for the agent. Importing reads and stores the package in a
worker thread; the exam itself (order, retries, score) lives in ``domain.decks.DeckExam``.
"""
from __future__ import annotations

import asyncio
import hashlib
import itertools
import json
import logging
import os
import random
import tempfile
import threading
from pathlib import Path, PureWindowsPath

from socra_server.adapters.anki_package import AnkiPackageError, read_apkg
from socra_server.adapters.deck_store import DeckStore
from socra_server.domain.decks import Deck, DeckExam

logger = logging.getLogger(__name__)

MAX_PACKAGE_BYTES = 512 * 1024 * 1024
MAX_SUBDECKS_LISTED = 60
# GetDriveTypeW's answer for a drive that is a mounted network share.
DRIVE_REMOTE = 4
_NETWORK_REFUSAL = "Socra imports decks from this computer only, not from a network path."


def _reply(status: str, **fields: object) -> str:
    return json.dumps({"status": status, **fields}, ensure_ascii=False)


def _error(message: str) -> str:
    return _reply("error", message=message)


def _is_unc(text: str) -> bool:
    """A UNC path (``\\\\host\\share``), however its separators are mixed: Windows reads ``/`` as ``\\``."""
    unified = text.replace("/", "\\")
    return unified.startswith("\\\\") or PureWindowsPath(unified).drive.startswith("\\\\")


def _drive_is_remote(root: str) -> bool:
    """Whether a drive root such as ``Z:\\`` is a mapped network share (Windows only)."""
    if os.name != "nt":
        return False
    import ctypes

    return ctypes.windll.kernel32.GetDriveTypeW(root) == DRIVE_REMOTE


def _resolved(source: Path) -> str:
    return str(source.resolve())


def _on_network(source: Path) -> bool:
    """Whether ``source`` lies on a network share, found without opening the file: a UNC path or a
    drive that is a mapped share, as written, and then as resolved (a junction or link may lead
    there). The written path is judged first, so a mapped drive is never resolved."""
    def remote(text: str) -> bool:
        drive = PureWindowsPath(text).drive
        return _is_unc(text) or bool(drive and _drive_is_remote(drive + "\\"))

    return remote(str(source)) or remote(_resolved(source))


class _TooLarge(Exception):
    """The package outgrew ``MAX_PACKAGE_BYTES`` while it was being copied."""


def _copy_private(source: Path, folder: Path) -> Path:
    """Copy ``source`` into a new private file in ``folder``, the only time the original is opened,
    and stop at ``MAX_PACKAGE_BYTES``. The copy is what gets hashed and read, so a file that
    changes (or is swapped) during the import cannot make the two disagree."""
    folder.mkdir(parents=True, exist_ok=True)
    handle, name = tempfile.mkstemp(prefix=".import-", suffix=".tmp", dir=folder)
    copy = Path(name)
    try:
        total = 0
        with os.fdopen(handle, "wb") as target, source.open("rb") as file:
            for chunk in iter(lambda: file.read(1024 * 1024), b""):
                total += len(chunk)
                if total > MAX_PACKAGE_BYTES:
                    raise _TooLarge
                target.write(chunk)
    except BaseException:
        _remove(copy)
        raise
    return copy


def _remove(path: Path) -> None:
    try:
        path.unlink()
    except FileNotFoundError:
        pass
    except OSError:
        # Windows: an indexer or antivirus may hold it for a moment; the folder is Socra's own.
        logger.warning("Could not remove the temporary copy %s", path)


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
        # Tickets for every draw of every exam of this session: an ``attempt`` is never reused.
        self._tickets = itertools.count(1)
        # One import at a time, so two calls for the same file never write its folder together.
        self._importing = threading.Lock()

    def reset(self) -> None:
        """Forget the exam in progress (a new session starts without one)."""
        self._exam = None

    async def import_deck(self, path: str) -> str:
        text = path.strip().strip('"')
        # Opening a UNC path makes Windows contact that host (and offer the user's credentials).
        if _is_unc(text):
            return _error(_NETWORK_REFUSAL)
        try:
            source = Path(text).expanduser()
            if source.suffix.lower() != ".apkg":
                return _error("Give the full path of an Anki package, a file ending in .apkg.")
            return await asyncio.to_thread(self._import_one_at_a_time, source)
        except AnkiPackageError as exc:
            return _error(str(exc))
        except OSError as exc:
            return _error(f"The deck could not be read or stored: {exc.strerror or exc}")
        except Exception as exc:
            logger.exception("Importing the deck %s failed", text)
            return _error(f"The deck could not be imported ({type(exc).__name__}: {exc}).")

    def _import_one_at_a_time(self, source: Path) -> str:
        with self._importing:
            return self._import(source)

    def _import(self, source: Path) -> str:
        # A mapped drive looks local; before the file is touched, ask where it really is.
        if _on_network(source):
            return _error(_NETWORK_REFUSAL)
        if not source.is_file():
            return _error(f"No file at {source}.")
        try:
            copy = _copy_private(source, self.store.root)
        except _TooLarge:
            return _error("The deck is larger than Socra accepts (512 MB).")
        try:
            deck_id = _deck_id(copy)
            deck = self.store.load(deck_id)
            status = "already_imported"
            if deck is None:
                contents = read_apkg(copy)
                if not contents.cards:
                    return _error("The deck has no cards Socra can ask.")
                deck = Deck(id=deck_id, name=source.stem, cards=contents.cards, skipped=contents.skipped)
                deck.subdecks()  # built before the deck is stored, then kept on it
                self.store.save(deck, contents.media)
                status = "imported"
        finally:
            _remove(copy)
        subdecks = deck.subdecks()
        return _reply(
            status, deck=deck.id, name=deck.name, cards=len(deck.cards), skipped=deck.skipped,
            subdecks=[{"path": path, "cards": count} for path, count in subdecks[:MAX_SUBDECKS_LISTED]],
            more_subdecks=max(0, len(subdecks) - MAX_SUBDECKS_LISTED),
        )

    def _load(self, deck_id: str) -> Deck | None:
        """The stored deck with its subdeck index built, off the event loop."""
        deck = self.store.load(deck_id)
        if deck is not None:
            deck.subdecks()
        return deck

    async def start_deck(self, deck_id: str, subdeck: str = "") -> str:
        deck = await asyncio.to_thread(self._load, deck_id.strip())
        if deck is None:
            return _error(f"No imported deck {deck_id!r}; call import_deck with the .apkg path first.")
        cards = deck.cards_in(subdeck)
        if cards is None:
            paths = [path for path, _ in deck.subdecks()][:MAX_SUBDECKS_LISTED]
            return _error(f"The deck has no subdeck {subdeck!r}. Its subdecks: {'; '.join(paths)}.")
        self._exam = DeckExam(deck, cards, self._rng, self._tickets)
        return _reply("started", deck=deck.id, subdeck=subdeck.strip() or None, cards=len(cards))

    async def next_card(self, skip: bool = False, attempt: int | None = None) -> str:
        """Draw the next card. ``attempt`` goes with ``skip``: the draw to drop, so a skip that
        arrives late is refused instead of dropping another card."""
        exam = self._exam
        if exam is None:
            return _reply("no_exam", message="No deck exam is running; call start_deck first.")
        if skip:
            refusal = exam.skip_refusal(attempt)
            if refusal is not None:
                return _error(refusal)
        drawn = exam.next(skip=skip)
        if drawn is None:
            return _reply("finished", score=exam.score())
        card, position, retry = drawn
        return _reply(
            "card", card=card.id, position=position, total=exam.total, retry=retry,
            remaining=exam.remaining, deck=card.deck, question=card.question, answer=card.answer,
            attempt=exam.attempt(card.id), answer_needs_picture=not card.answer.strip(),
            question_missing_images=card.question_missing_images,
            answer_missing_images=card.answer_missing_images,
            question_images=[f"deck:{exam.deck.id}/{name}" for name in card.question_images],
            answer_images=[f"deck:{exam.deck.id}/{name}" for name in card.answer_images],
        )

    def grade(self, card_id: str, verdict: str, *, attempt: int | None = None) -> tuple[bool, str]:
        """Grade a drawn card: (accepted, text for the agent). A refused verdict changes nothing.
        ``attempt``, when given, must be the ask the card is waiting on."""
        exam = self._exam
        if exam is None:
            return False, "No deck exam is running, so the card was not graded."
        refusal = exam.refusal(card_id.strip(), verdict, attempt)
        if refusal is not None:
            return False, refusal
        return True, exam.grade(card_id.strip(), verdict, attempt)
