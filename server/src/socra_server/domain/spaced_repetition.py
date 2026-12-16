"""Spaced repetition for flashcards: the verdicts the examiner gives and how a study queue is built.

Each answer is graded by the examiner as a verdict, which a scheduler (see ``ports.ReviewScheduler``;
the FSRS one lives in ``adapters.fsrs_scheduler``) turns into the card's next due time. What this
module knows of a schedule is only when its card is due, passed in as ``due_of``: a function from
a card id to a timezone-aware UTC datetime, or None for a card that is new (no schedule, or a
malformed one).

Nothing here reads the clock or touches I/O: every function that depends on the time takes it as
an argument, which keeps it testable on fixed dates.
"""
from __future__ import annotations

from collections.abc import Callable, Sequence
from dataclasses import dataclass
from datetime import datetime
from typing import Literal

Verdict = Literal["correct", "partial", "incorrect"]

DueOf = Callable[[str], "datetime | None"]


@dataclass(frozen=True)
class StudyQueue:
    """Cards to ask in one review session."""

    due: tuple[str, ...]
    new: tuple[str, ...]


def study_queue(card_ids: Sequence[str], due_of: DueOf, now: datetime, new_limit: int) -> StudyQueue:
    """Due cards (oldest due first, ties in input order), then up to ``new_limit`` new ones."""
    due: list[tuple[datetime, str]] = []
    new: list[str] = []
    for card_id in card_ids:
        when = due_of(card_id)
        if when is None:
            new.append(card_id)
        elif when <= now:
            due.append((when, card_id))
    due.sort(key=lambda item: item[0])  # stable: ties keep input order
    return StudyQueue(
        due=tuple(card_id for _when, card_id in due),
        new=tuple(new[: max(new_limit, 0)]),
    )


def count_due_by(card_ids: Sequence[str], due_of: DueOf, until: datetime) -> int:
    """How many scheduled cards are due at or before ``until`` (new cards are not counted)."""
    count = 0
    for card_id in card_ids:
        when = due_of(card_id)
        if when is not None and when <= until:
            count += 1
    return count
