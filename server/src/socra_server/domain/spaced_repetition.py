"""Spaced repetition for flashcards, built on FSRS.

Each answer is graded by the examiner as a verdict, and the verdict becomes an
FSRS rating:

    correct   -> Good
    partial   -> Hard
    incorrect -> Again

There is no Easy rating for now. A card's schedule is the JSON-safe dict that
``fsrs.Card.to_dict()`` produces, so callers can store it as-is.

Nothing here reads the clock or touches I/O: every method that depends on the
time takes it as an argument (timezone-aware UTC), which keeps the scheduler
testable on fixed dates.
"""
from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime
from typing import Any, Literal, get_args

from fsrs import Card, Rating, Scheduler

Verdict = Literal["correct", "partial", "incorrect"]

_RATINGS: dict[str, Rating] = {
    "correct": Rating.Good,
    "partial": Rating.Hard,
    "incorrect": Rating.Again,
}
assert set(_RATINGS) == set(get_args(Verdict))

# fsrs wants an integer id; the real card id is the key the caller stores the
# schedule under, so this one is never read.
_PLACEHOLDER_CARD_ID = 0


@dataclass(frozen=True)
class StudyQueue:
    """Cards to ask in one review session."""

    due: tuple[str, ...]
    new: tuple[str, ...]


def rating_for(verdict: str) -> Rating:
    try:
        return _RATINGS[verdict]
    except KeyError:
        raise ValueError(f"Unknown verdict: {verdict!r}") from None


def _parse_card(schedule: Mapping[str, Any]) -> Card:
    """The card of a stored schedule. Raises ValueError when it is malformed, a datetime
    without a UTC offset included (it cannot be compared with the aware clock)."""
    try:
        card = Card.from_dict(dict(schedule))  # type: ignore[arg-type]
    except (KeyError, TypeError, ValueError, AttributeError) as exc:
        raise ValueError(f"Malformed schedule: {exc}") from exc
    for name, when in (("due", card.due), ("last_review", card.last_review)):
        if when is not None and when.tzinfo is None:
            raise ValueError(f"Malformed schedule: {name} has no UTC offset")
    return card


def due_at(schedule: Mapping[str, Any]) -> datetime:
    """When the card is next due. Raises ValueError for a malformed schedule."""
    return _parse_card(schedule).due


class SpacedRepetition:
    def __init__(self, scheduler: Scheduler | None = None) -> None:
        self._scheduler = scheduler if scheduler is not None else Scheduler(enable_fuzzing=True)

    def review(self, schedule: Mapping[str, Any] | None, verdict: str, now: datetime) -> dict[str, Any]:
        """The schedule after answering at ``now``.

        ``schedule`` is None for a new card; a malformed one also starts the card
        over as new, as in ``study_queue``, so a corrupt entry never blocks a review.
        """
        rating = rating_for(verdict)
        card = self._card_or_none(schedule) or Card(card_id=_PLACEHOLDER_CARD_ID, due=now)
        reviewed, _log = self._scheduler.review_card(card, rating, review_datetime=now)
        return dict(reviewed.to_dict())

    def due_at(self, schedule: Mapping[str, Any]) -> datetime:
        return due_at(schedule)

    def study_queue(
        self,
        card_ids: Sequence[str],
        schedules: Mapping[str, Mapping[str, Any]],
        now: datetime,
        new_limit: int,
    ) -> StudyQueue:
        """Due cards (oldest due first, ties in input order), then up to ``new_limit`` new ones.

        A card with no schedule, or a malformed one, counts as new.
        """
        due: list[tuple[datetime, str]] = []
        new: list[str] = []
        for card_id in card_ids:
            when = self.due_or_none(schedules.get(card_id))
            if when is None:
                new.append(card_id)
            elif when <= now:
                due.append((when, card_id))
        due.sort(key=lambda item: item[0])  # stable: ties keep input order
        return StudyQueue(
            due=tuple(card_id for _when, card_id in due),
            new=tuple(new[: max(new_limit, 0)]),
        )

    def count_due_by(
        self,
        card_ids: Sequence[str],
        schedules: Mapping[str, Mapping[str, Any]],
        until: datetime,
    ) -> int:
        """How many scheduled cards are due at or before ``until`` (new cards are not counted)."""
        count = 0
        for card_id in card_ids:
            when = self.due_or_none(schedules.get(card_id))
            if when is not None and when <= until:
                count += 1
        return count

    @staticmethod
    def _card_or_none(schedule: Any) -> Card | None:
        if schedule is None:
            return None
        try:
            return _parse_card(schedule)
        except ValueError:
            return None

    @staticmethod
    def due_or_none(schedule: Mapping[str, Any] | None) -> datetime | None:
        """When the card is due; None for a card with no schedule or a malformed one (a new card)."""
        if schedule is None:
            return None
        try:
            return due_at(schedule)
        except ValueError:
            return None
