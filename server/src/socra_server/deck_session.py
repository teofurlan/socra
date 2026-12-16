"""The deck tools of an exam session: import an Anki package, start an exam on it, draw cards.

Every method returns JSON text for the agent. Importing reads and stores the package in a
worker thread; the exam itself (order, retries, score) lives in ``domain.decks.DeckExam``.
"""
from __future__ import annotations

import asyncio
import dataclasses
import hashlib
import itertools
import json
import logging
import os
import random
import tempfile
import threading
from collections.abc import Callable
from datetime import datetime, timedelta, timezone
from pathlib import Path, PureWindowsPath
from typing import Any

from socra_server.adapters.anki_package import AnkiPackageError, read_apkg
from socra_server.adapters.deck_store import DeckStore
from socra_server.adapters.fsrs_scheduler import FsrsScheduler
from socra_server.adapters.review_file import ReviewFile
from socra_server.domain.decks import DEFAULT_NEW_LIMIT, MAX_NEW_LIMIT, Deck, DeckExam
from socra_server.domain.spaced_repetition import count_due_by, study_queue
from socra_server.ports import ReviewScheduler

logger = logging.getLogger(__name__)

MAX_PACKAGE_BYTES = 512 * 1024 * 1024
MAX_SUBDECKS_LISTED = 60
MODES = ("review", "cram")
# "Due tomorrow" counts the cards due within this long from now.
DUE_SOON = timedelta(days=1)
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


def _utc_now() -> datetime:
    return datetime.now(timezone.utc)


@dataclasses.dataclass(frozen=True)
class _Run:
    """What the exam in progress needs besides its queue."""

    # Every card of the subdeck, asked or not, for the count of cards due soon.
    card_ids: tuple[str, ...]
    # The deck's schedules in review mode; None in cram mode, which never touches them.
    reviews: ReviewFile | None
    # Cards whose schedule was saved in this run; a re-ask of one is practice, not a review,
    # while a card whose save failed is scheduled by its next accepted grade.
    scheduled: set[str] = dataclasses.field(default_factory=set)


class DeckSession:
    def __init__(
        self,
        store: DeckStore | None = None,
        rng: random.Random | None = None,
        clock: Callable[[], datetime] | None = None,
        scheduler: ReviewScheduler | None = None,
    ) -> None:
        """``clock`` returns the current time as an aware UTC datetime."""
        self.store = store or DeckStore()
        self._rng = rng or random.Random()
        self._clock = clock or _utc_now
        self._scheduler = scheduler or FsrsScheduler()
        self._exam: DeckExam | None = None
        self._run: _Run | None = None
        # Tickets for every draw of every exam of this session: an ``attempt`` is never reused.
        self._tickets = itertools.count(1)
        # One import at a time, so two calls for the same file never write its folder together.
        self._importing = threading.Lock()

    def reset(self) -> None:
        """Forget the exam in progress (a new session starts without one)."""
        self._exam = None
        self._run = None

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

    async def start_deck(
        self, deck_id: str, subdeck: str = "", mode: str = "review", new_limit: int = DEFAULT_NEW_LIMIT,
    ) -> str:
        """Start an exam. ``review`` asks the cards due now, then up to ``new_limit`` new ones, and
        schedules what is answered; ``cram`` asks every card in random order and schedules nothing."""
        mode = (mode or "review").strip().casefold()
        if mode not in MODES:
            return _error(f"Unknown mode {mode!r}; use review or cram.")
        deck = await asyncio.to_thread(self._load, deck_id.strip())
        if deck is None:
            return _error(f"No imported deck {deck_id!r}; call import_deck with the .apkg path first.")
        cards = deck.cards_in(subdeck)
        if cards is None:
            paths = [path for path, _ in deck.subdecks()][:MAX_SUBDECKS_LISTED]
            return _error(f"The deck has no subdeck {subdeck!r}. Its subdecks: {'; '.join(paths)}.")
        scope = subdeck.strip() or None
        card_ids = tuple(card.id for card in cards)
        if mode == "cram":
            self._exam = DeckExam(deck, cards, self._rng, self._tickets)
            self._run = _Run(card_ids, None)
            return _reply("started", deck=deck.id, subdeck=scope, cards=len(cards), mode="cram")

        reviews = ReviewFile(self.store.reviews_path(deck.id))
        try:
            schedules = await asyncio.to_thread(reviews.read)
        except OSError as exc:
            return _error(f"The review state of this deck could not be read: {exc.strerror or exc}")
        now = self._clock()
        limit = min(max(new_limit, 0), MAX_NEW_LIMIT)
        queue = study_queue(card_ids, self._due_of(schedules), now, limit)
        order = [*queue.due, *queue.new]
        if not order:
            self._exam = None
            self._run = None
            return self._nothing_due(deck, scope, card_ids, schedules)
        by_id = {card.id: card for card in cards}
        self._exam = DeckExam(deck, [by_id[card_id] for card_id in order], self._rng, self._tickets, order=order)
        self._run = _Run(card_ids, reviews)
        return _reply(
            "started", deck=deck.id, subdeck=scope, cards=len(order), mode="review",
            due=len(queue.due), new=len(queue.new),
        )

    def _due_of(self, schedules: dict[str, dict[str, Any]]) -> Callable[[str], datetime | None]:
        return lambda card_id: self._scheduler.due_or_none(schedules.get(card_id))

    def _nothing_due(self, deck: Deck, scope: str | None, card_ids: tuple[str, ...], schedules: dict) -> str:
        # The scheduler's own classification: a malformed schedule is a new card here too.
        upcoming = []
        new_cards = 0
        for card_id in card_ids:
            when = self._scheduler.due_or_none(schedules.get(card_id))
            if when is None:
                new_cards += 1
            else:
                upcoming.append(when)
        return _reply(
            "nothing_due", deck=deck.id, subdeck=scope, cards=len(card_ids), new_cards=new_cards,
            next_due=min(upcoming).isoformat() if upcoming else None,
            message="No card is due now. Offer to ask all of its cards with start_deck mode=\"cram\" "
                    "(that does not change the schedule).",
        )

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
            fields = {}
            run = self._run
            if run is not None and run.reviews is not None:
                due_tomorrow = await self._due_soon(run)
                if due_tomorrow is not None:
                    fields["due_tomorrow"] = due_tomorrow
            return _reply("finished", score=exam.score(), **fields)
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

    async def _due_soon(self, run: _Run) -> int | None:
        """How many cards of the subdeck are due within a day from now, the ones just reviewed
        included; None when the review state cannot be read."""
        assert run.reviews is not None
        try:
            schedules = await asyncio.to_thread(run.reviews.read)
        except Exception:
            # The count is a courtesy: whatever went wrong reading, the score must still be reported.
            logger.warning("The review state could not be read for the cards due tomorrow", exc_info=True)
            return None
        return count_due_by(run.card_ids, self._due_of(schedules), self._clock() + DUE_SOON)

    async def grade(
        self, card_id: str, verdict: str, *, attempt: int | None = None
    ) -> tuple[bool, str]:
        """Grade a drawn card: (accepted, text for the agent). A refused verdict changes nothing
        and is never scheduled. ``attempt``, when given, must be the ask the card is waiting on.

        In review mode the first accepted grade of a card in this exam also reschedules it (and
        the next one, if saving that failed); a re-ask after a saved miss is practice inside the
        session and leaves the schedule alone."""
        exam = self._exam
        if exam is None:
            return False, "No deck exam is running, so the card was not graded."
        card_id = card_id.strip()
        refusal = exam.refusal(card_id, verdict, attempt)
        if refusal is not None:
            return False, refusal
        text = exam.grade(card_id, verdict, attempt)
        run = self._run
        if run is not None and run.reviews is not None and card_id not in run.scheduled:
            try:
                await asyncio.to_thread(self._schedule, run.reviews, card_id, verdict, self._clock())
                run.scheduled.add(card_id)
            except Exception:
                logger.exception("Saving the schedule of card %s failed", card_id)
                text += " The schedule of this card could not be saved."
        return True, text

    def _schedule(self, reviews: ReviewFile, card_id: str, verdict: str, now: datetime) -> None:
        schedule = self._scheduler.review(reviews.read().get(card_id), verdict, now)
        reviews.update(card_id, schedule)
