"""The FSRS scheduler behind the deck exam's spaced repetition.

A verdict becomes an FSRS rating:

    correct   -> Good
    partial   -> Hard
    incorrect -> Again

There is no Easy rating for now. A card's schedule is the JSON-safe dict that
``fsrs.Card.to_dict()`` produces, so callers can store it as-is. A malformed schedule counts as
a new card everywhere, so a corrupt entry never blocks a review.
"""
from __future__ import annotations

from collections.abc import Mapping
from datetime import datetime
from typing import Any, get_args

from fsrs import Card, Rating, Scheduler, State

from socra_server.domain.spaced_repetition import Verdict

_RATINGS: dict[str, Rating] = {
    "correct": Rating.Good,
    "partial": Rating.Hard,
    "incorrect": Rating.Again,
}
assert set(_RATINGS) == set(get_args(Verdict))

# fsrs wants an integer id; the real card id is the key the caller stores the
# schedule under, so this one is never read.
_PLACEHOLDER_CARD_ID = 0


def rating_for(verdict: str) -> Rating:
    try:
        return _RATINGS[verdict]
    except KeyError:
        raise ValueError(f"Unknown verdict: {verdict!r}") from None


def _check_state_fields(card: Card) -> None:
    """The fields FSRS asserts on when it reviews a card in this state."""
    needs_step = card.state in (State.Learning, State.Relearning)
    needs_memory = card.state in (State.Review, State.Relearning)
    if needs_step and (isinstance(card.step, bool) or not isinstance(card.step, int) or card.step < 0):
        raise ValueError(f"Malformed schedule: state {card.state.name} needs an integer step")
    if needs_memory and (card.stability is None or card.difficulty is None):
        raise ValueError(f"Malformed schedule: state {card.state.name} needs stability and difficulty")


def _parse_card(schedule: Mapping[str, Any]) -> Card:
    """The card of a stored schedule. Raises ValueError when it is malformed, a datetime
    without a UTC offset included (it cannot be compared with the aware clock) and a state
    without the fields FSRS needs to review it."""
    try:
        card = Card.from_dict(dict(schedule))  # type: ignore[arg-type]
    except (KeyError, TypeError, ValueError, AttributeError) as exc:
        raise ValueError(f"Malformed schedule: {exc}") from exc
    for name, when in (("due", card.due), ("last_review", card.last_review)):
        if when is not None and when.tzinfo is None:
            raise ValueError(f"Malformed schedule: {name} has no UTC offset")
    _check_state_fields(card)
    return card


def due_at(schedule: Mapping[str, Any]) -> datetime:
    """When the card is next due. Raises ValueError for a malformed schedule."""
    return _parse_card(schedule).due


class FsrsScheduler:
    def __init__(self, scheduler: Scheduler | None = None) -> None:
        self._scheduler = scheduler if scheduler is not None else Scheduler(enable_fuzzing=True)

    def review(self, schedule: Mapping[str, Any] | None, verdict: Verdict | str, now: datetime) -> dict[str, Any]:
        """The schedule after answering at ``now``.

        ``schedule`` is None for a new card; a malformed one also starts the card over as new.
        """
        rating = rating_for(verdict)
        card = self._card_or_none(schedule) or Card(card_id=_PLACEHOLDER_CARD_ID, due=now)
        reviewed, _log = self._scheduler.review_card(card, rating, review_datetime=now)
        return dict(reviewed.to_dict())

    def due_at(self, schedule: Mapping[str, Any]) -> datetime:
        return due_at(schedule)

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
