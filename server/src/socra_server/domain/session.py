"""Pure domain model for an exam session — no I/O."""
from __future__ import annotations

import dataclasses
from typing import Literal

TurnMode = Literal["auto", "push-to-talk"]
TurnState = Literal["idle", "speaking", "listening", "thinking"]


@dataclasses.dataclass
class ExamSession:
    """Mutable state for one exam session.  No threading, no I/O here."""

    # Current question
    question_index: int = 0
    # Increases on every set_question so a page can tell a stale click from a current one
    question_id: int = 0
    question_total: int = 0
    question_text: str = ""
    question_code: str | None = None
    # False when the host did not number the question (a conversational ask)
    question_numbered: bool = True
    question_options: list[str] = dataclasses.field(default_factory=list)
    question_multiple: bool = False

    # Protocol state shown on the page
    turn_state: TurnState = "idle"

    # Turn-taking mode chosen by the page
    mode: TurnMode = "auto"

    # Verbatim transcript from the last answer_audio chunk
    pending_answer: str | None = None

    # Index of the question that owns the pending answer
    pending_answer_index: int = -1

    # Options picked for the pending answer, in option order; None when not a pick
    pending_choice: list[str] | None = None

    # ------------------------------------------------------------------ #
    # Mutators                                                             #
    # ------------------------------------------------------------------ #

    def set_question(
        self,
        index: int,
        total: int,
        text: str,
        code: str | None = None,
        *,
        numbered: bool = True,
        options: list[str] | None = None,
        multiple: bool = False,
    ) -> None:
        self.question_id += 1
        self.question_index = index
        self.question_total = total
        self.question_text = text
        self.question_code = code
        self.question_numbered = numbered
        self.question_options = list(options) if options else []
        self.question_multiple = multiple
        self.pending_answer = None
        self.pending_answer_index = -1
        self.pending_choice = None

    def set_turn_state(self, state: TurnState) -> None:
        self.turn_state = state

    def set_mode(self, mode: TurnMode) -> None:
        self.mode = mode

    def store_answer(self, text: str, choice: list[str] | None = None) -> None:
        """Store a verbatim answer, and the options it picked, for the current question."""
        self.pending_answer = text
        self.pending_answer_index = self.question_index
        self.pending_choice = list(choice) if choice else None

    def clear_answer(self) -> None:
        """Discard the pending answer (reanswer flow)."""
        self.pending_answer = None
        self.pending_answer_index = -1
        self.pending_choice = None

    def has_answer_for(self, index: int) -> bool:
        return (
            self.pending_answer is not None
            and self.pending_answer_index == index
        )
