"""The modes of a project session: what each one tells the agent and which Socra tools it gets."""
from __future__ import annotations

import dataclasses
from typing import Literal

from socra_server.domain.speech import SPEECH_LANGUAGE_NAME

ModeId = Literal["agent", "mentor", "exam"]

SWITCH_MODE = "switch_mode"
SEARCH_TRANSCRIPT = "search_transcript"
RECORD_EXAM_RESULT = "record_exam_result"
PRESENT = "present"
CLEAR_SCENE = "clear_scene"
POINT_AT = "point_at"
SHOW_RESULT = "show_result"
REPLAY_STEP = "replay_step"
SCENE_GUIDE_TOOL = "scene_guide"
IMPORT_DECK = "import_deck"
START_DECK = "start_deck"
NEXT_CARD = "next_card"


class UnknownMode(ValueError):
    """The mode id is not one Socra offers."""


@dataclasses.dataclass(frozen=True)
class Mode:
    id: ModeId
    label: str
    # Appended to the backend's own system prompt for the whole session.
    instructions: str
    # Ids of the Socra tools the mode exposes (see socra_tools.TOOL_SPECS).
    tools: frozenset[str]
    # Closing instruction of the handoff seed when the user said nothing during the switch.
    opening: str
    # What to do after answering words the user said during the switch ("" = nothing more).
    after_pending: str = ""


_SCENE_CHECK = (
    "After present returns completed, offer by voice a short check of 2 or 3 questions about "
    "what the scene showed; never force it. If the user accepts, ask one question at a time, "
    "give brief spoken feedback (correct, partial or incorrect) and call record_exam_result "
    "after grading each answer. Before asking each question, call point_at with the scene objects "
    "it is about; call it with an empty list when the question is not about anything specific. "
    "A check may include one prediction question about a structure in the scene: point at it, "
    "ask what will happen if an operation is applied, wait for the answer, then call show_result "
    "and grade the answer against the outcome it returns. After an incorrect or partial answer, "
    "offer to go over the related step again; if the user accepts, call replay_step with a new "
    "short explanation of that step that addresses what they got wrong (never the step's original "
    "words) and targets on the part they confused. "
    "When the check ends or the user declines, call clear_scene and continue the conversation "
    "normally. "
)

# What every spoken reply must follow, in a project session and in a plain agent session (Pi).
VOICE_RULES = (
    "Socra is a voice layer: your replies are spoken aloud, so keep them short and plain. "
    f"Always reply in {SPEECH_LANGUAGE_NAME}: Socra listens and speaks only "
    f"{SPEECH_LANGUAGE_NAME}, so a message that reads like another language was misheard; "
    "ask the user to repeat it instead of switching language. "
)

# Appended to a backend without modes (Pi): it has no Socra tools, so this holds only the voice
# rules. Plain characters only: the Windows pi.cmd shim passes it on through cmd.exe.
PLAIN_AGENT_INSTRUCTIONS = (
    f"{VOICE_RULES}When you change code, say in one or two plain sentences what you changed and "
    "why; never read code, diffs or command output aloud, and skip tables and long lists."
)

_DECK_EXAM = (
    "When the user wants to be examined on an Anki deck (an .apkg file), find the file with your "
    "tools and call import_deck with its full path. Say in one or two sentences which subdecks it "
    "has, with their card counts, and ask which one to practise (or all of it); then call "
    "start_deck, in review mode (the default, spaced repetition), and tell the user in one "
    "sentence how many cards are due and how many are new. When start_deck returns nothing_due, "
    "say so and when the next card is due, and offer to go through the whole deck with mode "
    "cram, which does not change the schedule; use cram too whenever the user asks to go "
    "through the whole deck. For each card call next_card and ask its question in your own spoken words "
    "without changing its meaning; never reveal or hint at the card's answer before the user "
    "answers. Grade the spoken answer against the card's answer, say briefly whether it was "
    "right and, when it was not, what the answer is, and call record_exam_result with the card "
    "id and its attempt number. Socra cannot show card pictures yet: when a question only makes "
    "sense with its question_images, or question_missing_images is above zero (a picture the "
    "import could not recover), say so in one sentence and call next_card with skip true and "
    "the card's attempt. When answer_needs_picture is true the card has no text answer to grade against: skip it the same "
    "way, until pictures can be shown. When answer_missing_images is above zero, grade only on "
    "the answer's text. "
    "Stop when next_card returns finished and say the score and, after a review session, how "
    "many cards are due tomorrow, in one or two sentences. "
)

_COMMON = (
    f"{VOICE_RULES}"
    "When the user asks to switch between the agent, mentor and exam modes, call the switch_mode "
    "tool; Socra asks the user to confirm on screen. If the notes you were given lack a "
    "detail, call search_transcript to look it up in the previous session."
)

MODES: dict[str, Mode] = {
    # The coding agent: no read-only rule and no scene tools. Permissions are the backend's own
    # (Claude Code asks the user on the page before a tool that changes something).
    "agent": Mode(
        id="agent",
        label="Agent",
        instructions=(
            "You are working as a coding agent in the user's project. Make the changes the user "
            "asks for with your normal tools. After a change, say in one or two plain sentences "
            "what you changed and why; never read code, diffs or command output aloud. "
            f"{_COMMON}"
        ),
        tools=frozenset({SWITCH_MODE, SEARCH_TRANSCRIPT}),
        opening=(
            "Say in one spoken sentence what you will work on, grounded in the context carried "
            "over above, and wait for the user's go-ahead before changing any file."
        ),
    ),
    # Placeholder: the real mentor instructions belong to issue #18.
    "mentor": Mode(
        id="mentor",
        label="Mentor",
        instructions=(
            "You are a mentor. Explain the user's project and the code in it so they "
            "understand it. Read files as needed with the file reading and search tools, "
            "not shell commands, and do not edit files or run commands "
            f"that change anything. When an explanation is about structure, a flow or data (how a "
            "module or a request works in this project, a data structure or an algorithm), show "
            "it: call scene_guide, then present a scene; otherwise just talk. "
            f"{_SCENE_CHECK}"
            f"{_COMMON}"
        ),
        tools=frozenset(
            {SWITCH_MODE, SEARCH_TRANSCRIPT, RECORD_EXAM_RESULT, SCENE_GUIDE_TOOL, PRESENT, CLEAR_SCENE, POINT_AT, SHOW_RESULT, REPLAY_STEP}
        ),
        opening=(
            "Now say, in one spoken sentence, what you understand the situation to be, "
            "so the user can correct you. Do not start any work yet."
        ),
    ),
    "exam": Mode(
        id="exam",
        label="Exam",
        instructions=(
            "You are examining the user orally about their project, or on an Anki deck they "
            "give you. Ask one question at a "
            "time, listen to the spoken answer, give brief spoken feedback, then ask the "
            "next. After grading each answer, call record_exam_result with the question, a "
            "verdict (correct, partial or incorrect) and a short note. Do not edit files. "
            "To show the code or diagram a question refers to, call scene_guide then present; "
            "never show the answer. "
            f"{_DECK_EXAM}"
            f"{_SCENE_CHECK}"
            f"{_COMMON}"
        ),
        tools=frozenset(
            {
                SWITCH_MODE, SEARCH_TRANSCRIPT, RECORD_EXAM_RESULT, SCENE_GUIDE_TOOL, PRESENT, CLEAR_SCENE,
                POINT_AT, SHOW_RESULT, REPLAY_STEP, IMPORT_DECK, START_DECK, NEXT_CARD,
            }
        ),
        opening=(
            "Start the exam now: ask the first question right away, with at most a very short "
            "lead-in, grounded in the context carried over above. Do not restate the situation."
        ),
        after_pending=(
            " Then continue the exam: ask the first question if you have not asked it yet."
        ),
    ),
}

DEFAULT_MODE: ModeId = "mentor"


def get_mode(mode_id: str) -> Mode:
    mode = MODES.get(mode_id)
    if mode is None:
        raise UnknownMode(f"Unknown mode: {mode_id!r}")
    return mode
