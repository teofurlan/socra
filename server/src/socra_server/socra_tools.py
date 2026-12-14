"""Socra's own tools for an agent session, defined once for every backend that can host them.

A ``ToolSpec`` is backend-neutral: an id, a description, a JSON schema and a handler that
talks to a ``SocraToolbox``. A backend adapter wraps the specs its mode lists. To add a tool
(for example the narrated walkthrough), append a spec to ``TOOL_SPECS`` and list its id in
the modes that expose it (``domain/modes.py``).
"""
from __future__ import annotations

import dataclasses
from collections.abc import Awaitable, Callable
from typing import Any

from socra_server.domain.decks import DEFAULT_NEW_LIMIT, MAX_NEW_LIMIT
from socra_server.domain.modes import (
    CLEAR_SCENE,
    IMPORT_DECK,
    NEXT_CARD,
    POINT_AT,
    PRESENT,
    RECORD_EXAM_RESULT,
    REPLAY_STEP,
    SCENE_GUIDE_TOOL,
    SHOW_RESULT,
    SEARCH_TRANSCRIPT,
    START_DECK,
    SWITCH_MODE,
    Mode,
)
from socra_server.domain.scene import PRESENT_PURPOSE, PRESENT_SUMMARY
from socra_server.domain.scene_guide import TOPICS, scene_guide
from socra_server.ports import SocraToolbox

VERDICTS = ("correct", "partial", "incorrect")
SEARCH_LIMIT = 5
_NO_DECKS = "Decks are not available in this session."
_NOT_EXAM_MODE = "The deck exam belongs to Exam mode; nothing was changed. Switch to Exam mode to continue it."
ToolHandler = Callable[[SocraToolbox, dict[str, Any]], Awaitable[str]]


@dataclasses.dataclass(frozen=True)
class ToolSpec:
    id: str
    description: str
    schema: dict[str, Any]
    handler: ToolHandler


async def _switch_mode(toolbox: SocraToolbox, args: dict[str, Any]) -> str:
    return await toolbox.switch_mode(str(args.get("mode", "")))


async def _record_exam_result(toolbox: SocraToolbox, args: dict[str, Any]) -> str:
    verdict = str(args.get("verdict", ""))
    if verdict not in VERDICTS:
        return "The verdict must be one of: correct, partial or incorrect."
    question, note = str(args.get("question", "")), str(args.get("note", ""))
    card = str(args.get("card") or "").strip()
    if card:
        attempt = args.get("attempt")
        if attempt is None or attempt == "":
            return await toolbox.record_exam_result(question, verdict, note, card=card)
        try:
            number = int(attempt)
        except (TypeError, ValueError):
            return "The attempt must be the whole number next_card gave; nothing was recorded."
        return await toolbox.record_exam_result(question, verdict, note, card=card, attempt=number)
    return await toolbox.record_exam_result(question, verdict, note)


async def _import_deck(toolbox: SocraToolbox, args: dict[str, Any]) -> str:
    return await toolbox.import_deck(str(args.get("path", "")))


async def _start_deck(toolbox: SocraToolbox, args: dict[str, Any]) -> str:
    try:
        new_limit = int(args.get("new_limit", DEFAULT_NEW_LIMIT))
    except (TypeError, ValueError):
        new_limit = DEFAULT_NEW_LIMIT
    return await toolbox.start_deck(
        str(args.get("deck", "")), str(args.get("subdeck") or ""),
        str(args.get("mode") or "review"), new_limit,
    )


async def _next_card(toolbox: SocraToolbox, args: dict[str, Any]) -> str:
    if args.get("skip") is not True:
        return await toolbox.next_card()
    attempt = args.get("attempt")
    if attempt is None or attempt == "":
        return await toolbox.next_card(skip=True)
    try:
        number = int(attempt)
    except (TypeError, ValueError):
        return "The attempt must be the whole number next_card gave; nothing was skipped."
    return await toolbox.next_card(skip=True, attempt=number)


async def _search_transcript(toolbox: SocraToolbox, args: dict[str, Any]) -> str:
    limit = args.get("limit")
    hits = await toolbox.search_transcript(
        str(args.get("query", "")), limit if isinstance(limit, int) and limit > 0 else SEARCH_LIMIT
    )
    if not hits:
        return "No matches in the previous session's transcript."
    return "\n".join(f"turn {h.turn} ({h.role}): {h.snippet}" for h in hits)


async def _present(toolbox: SocraToolbox, args: dict[str, Any]) -> str:
    return await toolbox.present(args.get("scene"))


async def _clear_scene(toolbox: SocraToolbox, _args: dict[str, Any]) -> str:
    return await toolbox.clear_scene()


async def _point_at(toolbox: SocraToolbox, args: dict[str, Any]) -> str:
    return await toolbox.point_at(args.get("targets"))


async def _show_result(toolbox: SocraToolbox, args: dict[str, Any]) -> str:
    return await toolbox.show_result(args)


async def _replay_step(toolbox: SocraToolbox, args: dict[str, Any]) -> str:
    return await toolbox.replay_step(args)


async def _scene_guide(_toolbox: SocraToolbox, args: dict[str, Any]) -> str:
    topic = args.get("topic")
    return scene_guide(topic if isinstance(topic, str) else "")


TOOL_SPECS: tuple[ToolSpec, ...] = (
    ToolSpec(
        SWITCH_MODE,
        "Ask to switch this project session to another mode. Use it when the user asks to "
        "be examined or to be mentored, or to go back to coding. Socra shows the user a "
        "confirmation and switches only if they accept, so say you asked and wait.",
        {
            "type": "object",
            "properties": {"mode": {"type": "string", "enum": ["agent", "mentor", "exam"]}},
            "required": ["mode"],
        },
        _switch_mode,
    ),
    ToolSpec(
        SEARCH_TRANSCRIPT,
        "Search the previous session's transcript for a word or phrase when the handoff "
        "notes lack a detail.",
        {
            "type": "object",
            "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}},
            "required": ["query"],
        },
        _search_transcript,
    ),
    ToolSpec(
        RECORD_EXAM_RESULT,
        "Record the verdict on one answer to an exam or check question after grading it. For a "
        "deck card, pass its id as card and the attempt number next_card gave with it: a partial or "
        "incorrect card is asked again later, and a verdict for an earlier draw of the card (this exam "
        "or a previous one) is refused.",
        {
            "type": "object",
            "properties": {
                "question": {"type": "string"},
                "verdict": {"type": "string", "enum": list(VERDICTS)},
                "note": {"type": "string"},
                "card": {"type": "string", "description": "Id of the deck card graded, from next_card"},
                "attempt": {"type": "integer", "description": "The attempt of that card, from next_card"},
            },
            "required": ["question", "verdict"],
        },
        _record_exam_result,
    ),
    ToolSpec(
        SCENE_GUIDE_TOOL,
        "Call before present. Returns how to write a narrated scene (rules, format, primitives) "
        "and an example. topic is code to explain a module, flow or function of the project, or "
        "concept to explain a programming concept.",
        {
            "type": "object",
            "properties": {"topic": {"type": "string", "enum": list(TOPICS)}},
            "required": ["topic"],
        },
        _scene_guide,
    ),
    ToolSpec(
        PRESENT,
        f"{PRESENT_PURPOSE} {PRESENT_SUMMARY}",
        {
            "type": "object",
            "properties": {"scene": {"type": "object", "description": "The narrated scene to play."}},
            "required": ["scene"],
        },
        _present,
    ),
    ToolSpec(
        CLEAR_SCENE,
        "Removes the finished scene from the user's screen. Call it when the check after a "
        "scene ends or is declined. A scene that is still playing is not removed.",
        {"type": "object", "properties": {}},
        _clear_scene,
    ),
    ToolSpec(
        POINT_AT,
        "Highlights objects of the finished scene on the user's screen while you ask about them. "
        "Call it right before asking each check question; an empty list removes the highlight. "
        "Object ids must be code, diagram or structure objects of the scene you presented. Parts: a diagram node id; in a "
        "structure cell:<index>, bucket:<b>, entry:<b>:<pos> or node:<key>; code uses lines "
        "[start, end] (1-based). Invalid targets come back as errors and nothing is highlighted.",
        {
            "type": "object",
            "properties": {
                "targets": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "object": {"type": "string", "description": "Id of an object of the scene"},
                            "part": {"type": "string", "description": "Optional part of the object"},
                            "lines": {
                                "type": "array", "items": {"type": "integer"},
                                "minItems": 2, "maxItems": 2,
                                "description": "Code only: [start, end] line range",
                            },
                        },
                        "required": ["object"],
                    },
                },
            },
            "required": ["targets"],
        },
        _point_at,
    ),
    ToolSpec(
        SHOW_RESULT,
        "Shows the real outcome of one operation on a structure of the finished scene, animated on "
        "the user's screen, for a prediction question. Ask the question first (point_at the structure, "
        "say what will be done, e.g. insert 12), wait for the answer, then call this and grade the "
        "answer against the outcome text it returns. object is the structure's id; op is an "
        "operation like a scene cue uses for that kind: array set {index, value}, swap or compare "
        "{indexes}, highlight {indexes}; stack push {value} or pop; queue enqueue {value} or "
        "dequeue; hashTable and tree insert, lookup {key} (also remove for hashTable, highlight "
        "for tree). It applies to what is on screen now, so calls chain. Invalid input comes back "
        "as errors and nothing is shown.",
        {
            "type": "object",
            "properties": {
                "object": {"type": "string", "description": "Id of a structure object of the scene"},
                "op": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "description": 'Operation name, e.g. "insert"'},
                        "params": {"type": "object", "description": 'Its params, e.g. {"key": 12}'},
                    },
                    "required": ["action"],
                },
            },
            "required": ["object", "op"],
        },
        _show_result,
    ),
    ToolSpec(
        REPLAY_STEP,
        "Goes over one step of the finished scene again: its picture is shown again and you say a NEW "
        "short explanation of it. Use it when the user accepts your offer to see the related step "
        "again after a miss. step is a step id of the scene (an unknown id comes back with the valid "
        "ones). say is required: what you will say, written for what this user got wrong, never the "
        "step's original words (that is rejected). targets, optional, highlights the part they "
        "confused, same shape as point_at, checked before anything plays. Returns once it has "
        "played, or stopped.",
        {
            "type": "object",
            "properties": {
                "step": {"type": "string", "description": "Id of a step of the scene"},
                "say": {"type": "string", "description": "Your new short explanation, aimed at the user's mistake"},
                "targets": {
                    "type": "array",
                    "description": "Optional objects to highlight, same shape as point_at targets",
                    "items": {"type": "object"},
                },
            },
            "required": ["step", "say"],
        },
        _replay_step,
    ),
    ToolSpec(
        IMPORT_DECK,
        "Imports an Anki deck (.apkg) so you can examine the user on its cards. path is the "
        "file's full path; find it with your tools. Importing the same file again is instant. "
        "Returns the deck id, its card count and its subdecks (path and cards), or an error.",
        {
            "type": "object",
            "properties": {"path": {"type": "string", "description": "Full path of the .apkg file"}},
            "required": ["path"],
        },
        _import_deck,
    ),
    ToolSpec(
        START_DECK,
        "Starts an exam on an imported deck; missed cards are asked again later. subdeck is a path "
        "from import_deck (Parent::Child) and includes every deck below it; omit it for the whole "
        "deck. mode review (the default) is spaced repetition: it asks the cards due now, then up "
        "to new_limit new ones (default 20), and schedules each answer; the reply gives due and "
        "new counts. When nothing is due it does not start an exam and returns status nothing_due "
        "with the card count and next_due (ISO time). mode cram asks every card in random order "
        "and never changes the schedule. Replaces any deck exam in progress.",
        {
            "type": "object",
            "properties": {
                "deck": {"type": "string", "description": "Deck id from import_deck"},
                "subdeck": {"type": "string", "description": "Optional subdeck path"},
                "mode": {"type": "string", "enum": ["review", "cram"], "description": "review (default) or cram"},
                "new_limit": {
                    "type": "integer", "minimum": 0, "maximum": MAX_NEW_LIMIT,
                    "description": "Most new cards a review session adds to the due ones (default 20)",
                },
            },
            "required": ["deck"],
        },
        _start_deck,
    ),
    ToolSpec(
        NEXT_CARD,
        "Draws the next card of the deck exam: card id, question, answer (only for grading; never "
        "say it before the user answers), question_images and answer_images (deck:<id>/<file> "
        "names of the card's pictures), question_missing_images and answer_missing_images (pictures "
        "the import could not recover), answer_needs_picture (the answer has no text, so it cannot "
        "be graded), attempt (pass it to record_exam_result), position of total and whether it is "
        "a retry. A card drawn "
        "and not graded comes back at the end; pass skip true and that card's attempt to drop it "
        "instead (a card you cannot ask): a skip for an earlier draw is refused. Returns finished "
        "with the score when no card is left; after a review session it also gives due_tomorrow, "
        "the number of the subdeck's cards due within the next 24 hours.",
        {
            "type": "object",
            "properties": {
                "skip": {"type": "boolean", "description": "Drop the ungraded card just drawn instead of asking it again later"},
                "attempt": {"type": "integer", "description": "With skip: the attempt of the card to drop, from next_card"},
            },
        },
        _next_card,
    ),
)


def specs_for(mode: Mode) -> list[ToolSpec]:
    return [spec for spec in TOOL_SPECS if spec.id in mode.tools]


@dataclasses.dataclass
class CallbackToolbox:
    """A toolbox built from async callbacks, so the app wires it without a subclass."""

    switch: Callable[[str], Awaitable[str]]
    record: Callable[[str, str, str], Awaitable[str]]
    search: Callable[[str, int], Awaitable[list[Any]]]
    play: Callable[[Any], Awaitable[str]]
    clear: Callable[[], Awaitable[str]]
    point: Callable[[Any], Awaitable[str]]
    show: Callable[[Any], Awaitable[str]]
    replay: Callable[[Any], Awaitable[str]]
    # The deck tools (DeckSession); a session without them answers that decks are unavailable.
    decks: Any = None
    # The mode the session is in now. The deck exam survives a mode switch, so the deck tools
    # answer only in Exam mode (a mode that lists record_exam_result could grade its cards).
    # None: no restriction.
    mode: Callable[[], str | None] | None = None

    def _outside_exam(self) -> bool:
        return self.mode is not None and self.mode() != "exam"

    async def switch_mode(self, target: str) -> str:
        return await self.switch(target)

    async def record_exam_result(
        self, question: str, verdict: str, note: str, card: str = "", attempt: int | None = None
    ) -> str:
        if not card:
            return await self.record(question, verdict, note)
        if self.decks is None:
            return f"{await self.record(question, verdict, note)} {_NO_DECKS}"
        if self._outside_exam():
            return _NOT_EXAM_MODE
        # Grade first: a card that was not drawn, or was graded already, records nothing.
        accepted, graded = await self.decks.grade(card, verdict, attempt=attempt)
        if not accepted:
            return graded
        return f"{await self.record(question, verdict, note)} {graded}"

    async def import_deck(self, path: str) -> str:
        if self.decks is not None and self._outside_exam():
            return _NOT_EXAM_MODE
        return await self.decks.import_deck(path) if self.decks is not None else _NO_DECKS

    async def start_deck(
        self, deck: str, subdeck: str = "", mode: str = "review", new_limit: int = DEFAULT_NEW_LIMIT,
    ) -> str:
        if self.decks is None:
            return _NO_DECKS
        if self._outside_exam():
            return _NOT_EXAM_MODE
        return await self.decks.start_deck(deck, subdeck, mode, new_limit)

    async def next_card(self, skip: bool = False, attempt: int | None = None) -> str:
        if self.decks is not None and self._outside_exam():
            return _NOT_EXAM_MODE
        return await self.decks.next_card(skip, attempt) if self.decks is not None else _NO_DECKS

    async def search_transcript(self, query: str, limit: int) -> list[Any]:
        return await self.search(query, limit)

    async def present(self, scene: Any) -> str:
        return await self.play(scene)

    async def clear_scene(self) -> str:
        return await self.clear()

    async def point_at(self, targets: Any) -> str:
        return await self.point(targets)

    async def show_result(self, args: Any) -> str:
        return await self.show(args)

    async def replay_step(self, args: Any) -> str:
        return await self.replay(args)
