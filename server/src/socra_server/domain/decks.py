"""Flashcard decks and the oral exam drawn from one — pure, no I/O.

A deck is what an import keeps of an Anki package: each card's question and answer as plain
text, the deck path it belongs to (``Parent::Child``) and the images each side shows. A
``DeckExam`` asks the cards of one subdeck in random order and puts a missed card back a few
cards later, so the agent never has to remember the order or the score.
"""
from __future__ import annotations

import dataclasses
import functools
import itertools
import random
from collections.abc import Iterator, Sequence

SEPARATOR = "::"
VERDICTS = ("correct", "partial", "incorrect")
# A missed card comes back after this many other cards (or at the end of a shorter queue).
RETRY_GAP = 3
# How many times one card is asked at most, its first time included.
MAX_ASKS = 3
# How many times one card is drawn at most. A draw the agent never graded (the user interrupted)
# does not use up an ask, so a card is never lost on its last ask; this bounds how often that can
# repeat, so an exam whose agent never grades still ends.
MAX_DRAWS = 2 * MAX_ASKS
MAX_MISSED_LISTED = 10
# New cards a review session adds to the due ones, by default and at most.
DEFAULT_NEW_LIMIT = 20
MAX_NEW_LIMIT = 200


@dataclasses.dataclass(frozen=True)
class Card:
    id: str
    deck: str
    question: str
    answer: str
    # Media file names of the deck (``m3.png``) each side shows; an answer lists only its own.
    question_images: tuple[str, ...] = ()
    answer_images: tuple[str, ...] = ()
    # Pictures a side referenced that the import could not recover (missing, unsupported or
    # unreadable): a card with a lost question picture is not a text-only card.
    question_missing_images: int = 0
    answer_missing_images: int = 0


def _subdeck_counts(cards: Sequence[Card]) -> tuple[tuple[str, int], ...]:
    counts: dict[str, int] = {}
    for card in cards:
        parts = card.deck.split(SEPARATOR)
        for depth in range(1, len(parts) + 1):
            path = SEPARATOR.join(parts[:depth])
            counts[path] = counts.get(path, 0) + 1
    return tuple(sorted(counts.items(), key=lambda item: item[0].casefold()))


@dataclasses.dataclass(frozen=True)
class Deck:
    id: str
    name: str
    cards: tuple[Card, ...]
    # Notes the import could not turn into spoken questions (image occlusion, empty cards).
    skipped: int = 0

    @functools.cached_property
    def _subdeck_index(self) -> tuple[tuple[str, int], ...]:
        return _subdeck_counts(self.cards)

    def subdecks(self) -> list[tuple[str, int]]:
        """Every deck path with cards in it or below it, with that card count, sorted. Built on
        the first call and kept: the import calls it before the deck is saved."""
        return list(self._subdeck_index)

    def cards_in(self, subdeck: str) -> list[Card] | None:
        """The cards of ``subdeck`` and every deck below it; all cards for an empty path;
        None when no deck has that path (compared without case)."""
        wanted = subdeck.strip().casefold()
        if not wanted:
            return list(self.cards)
        found = [
            card for card in self.cards
            if card.deck.casefold() == wanted or card.deck.casefold().startswith(wanted + SEPARATOR)
        ]
        return found or None


@dataclasses.dataclass
class _Progress:
    # Draws of the card, graded or not; ``graded`` counts the ones that got a verdict.
    asks: int = 0
    graded: int = 0
    # The ticket of the current ask (see ``DeckExam``); 0 before the card is drawn.
    ticket: int = 0
    verdict: str | None = None


class DeckExam:
    """The queue of one exam over a list of cards.

    Every draw takes a ticket from ``tickets``, which is the ``attempt`` next_card reports. A
    session passes one counter to all its exams, so a verdict held from an earlier exam never
    matches a draw of this one."""

    def __init__(
        self,
        deck: Deck,
        cards: Sequence[Card],
        rng: random.Random,
        tickets: Iterator[int] | None = None,
        order: Sequence[str] | None = None,
    ) -> None:
        """``order`` lists the card ids in the order to ask them (each card exactly once);
        without it the cards are shuffled with ``rng``."""
        self._tickets = tickets if tickets is not None else itertools.count(1)
        self.deck = deck
        self._cards = {card.id: card for card in cards}
        self._queue = [card.id for card in cards]
        if order is None:
            rng.shuffle(self._queue)
        else:
            if len(order) != len(self._cards) or set(order) != set(self._cards):
                raise ValueError("The order must list every card of the exam exactly once.")
            self._queue = list(order)
        self._progress = {card.id: _Progress() for card in cards}
        # Cards drawn and not graded yet: only these accept a verdict.
        self._awaiting: set[str] = set()
        self._first_asks = 0

    @property
    def total(self) -> int:
        return len(self._cards)

    def next(self, skip: bool = False) -> tuple[Card, int, bool] | None:
        """The next card, its position among first asks and whether it is a retry; None at the end.

        A card drawn and not graded (the user interrupted, the call was repeated) goes back to
        the end of the queue, even on its last ask, so moving on never loses it; only MAX_DRAWS
        stops that. ``skip`` drops it instead (it counts as ungraded)."""
        for card_id in sorted(self._awaiting, key=list(self._cards).index):
            if not skip and self._progress[card_id].asks < MAX_DRAWS:
                self._queue.append(card_id)
        self._awaiting.clear()
        if not self._queue:
            return None
        card_id = self._queue.pop(0)
        progress = self._progress[card_id]
        retry = progress.asks > 0
        progress.asks += 1
        progress.ticket = next(self._tickets)
        if not retry:
            self._first_asks += 1
        self._awaiting.add(card_id)
        return self._cards[card_id], self._first_asks, retry

    def skip_refusal(self, attempt: int | None) -> str | None:
        """Why a skip of the draw ``attempt`` cannot be taken now; None when it can. Without an
        ``attempt`` a skip drops whatever is pending. A skip is tied to the draw it was meant for,
        so one that arrives late never drops a later draw, or a card of another exam."""
        if attempt is None or any(self._progress[card_id].ticket == attempt for card_id in self._awaiting):
            return None
        return (
            f"That skip is for an earlier draw (attempt {attempt}); the card pending now is not "
            "that one, so nothing was skipped."
        )

    def attempt(self, card_id: str) -> int:
        """The ticket of this card's current ask: a number no other draw of the session shares."""
        return self._progress[card_id].ticket

    def refusal(self, card_id: str, verdict: str, attempt: int | None = None) -> str | None:
        """Why a verdict on this card cannot be taken now; None when it can. ``attempt``, when
        given, is the ask the verdict answers (the ``attempt`` next_card reported)."""
        if verdict not in VERDICTS:
            return "The verdict must be one of: correct, partial or incorrect."
        if card_id not in self._cards:
            return f"Card {card_id} is not in this exam."
        if not self._cards[card_id].answer.strip():
            return (
                f"Card {card_id} has no text answer to grade against (its answer is a picture); "
                "it was not graded. Call next_card with skip true."
            )
        if card_id not in self._awaiting:
            return f"Card {card_id} was not drawn or is already graded; call next_card."
        if attempt is not None and attempt != self._progress[card_id].ticket:
            return (
                f"That verdict is for an earlier ask of card {card_id}; it was asked again since "
                f"(now attempt {self._progress[card_id].ticket}), so nothing was recorded."
            )
        return None

    def was_graded(self, card_id: str) -> bool:
        """Whether this card already got a verdict in this exam (a re-ask after a miss has)."""
        progress = self._progress.get(card_id)
        return progress is not None and progress.verdict is not None

    def grade(self, card_id: str, verdict: str, attempt: int | None = None) -> str:
        """Record the verdict on a drawn card; a miss puts it back later. Returns text for the agent."""
        refusal = self.refusal(card_id, verdict, attempt)
        if refusal is not None:
            return refusal
        self._awaiting.discard(card_id)
        progress = self._progress[card_id]
        progress.verdict = verdict
        progress.graded += 1
        if verdict == "correct":
            return "Graded."
        if progress.graded >= MAX_ASKS or progress.asks >= MAX_DRAWS:
            return f"Graded; card {card_id} was asked {progress.asks} times and will not come back."
        self._queue.insert(min(RETRY_GAP, len(self._queue)), card_id)
        return "Graded; this card will be asked again later."

    @property
    def remaining(self) -> int:
        return len(self._queue)

    def score(self) -> dict:
        """The last verdict of every card, and the questions of the cards still missed."""
        counts = {verdict: 0 for verdict in VERDICTS} | {"ungraded": 0}
        missed: list[dict[str, str]] = []
        for card_id, card in self._cards.items():
            verdict = self._progress[card_id].verdict
            counts[verdict or "ungraded"] += 1
            if verdict in ("partial", "incorrect") and len(missed) < MAX_MISSED_LISTED:
                missed.append({"card": card_id, "question": card.question})
        return {"total": self.total, **counts, "missed": missed}
