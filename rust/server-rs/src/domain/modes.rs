//! Port of `server/src/socra_server/domain/modes.py`: the `Mode` dataclass, the tool-id constants,
//! the mode catalogue and `get_mode`.
//! The instruction texts depend on the language (ADR-007): they take a `Language`, and `modes()` and
//! `get_mode` use the process language, read once from `SOCRA_LANGUAGE`.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use crate::domain::speech::{Language, language};
use crate::pyfmt::py_str_repr;

/// The id of a mode (`ModeId = Literal["agent", "mentor", "exam"]`).
///
/// Rust: an enum; `as_str` gives the Python text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModeId {
    Agent,
    Mentor,
    Exam,
}

impl ModeId {
    /// The id as the Python code and the page spell it.
    pub fn as_str(self) -> &'static str {
        match self {
            ModeId::Agent => "agent",
            ModeId::Mentor => "mentor",
            ModeId::Exam => "exam",
        }
    }
}

/// One mode of a project session: what it tells the agent and which Socra tools it gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mode {
    pub id: ModeId,
    pub label: String,
    /// Appended to the backend's own system prompt for the whole session.
    pub instructions: String,
    /// Ids of the Socra tools the mode exposes (see `socra_tools.TOOL_SPECS`).
    /// Rust: a `BTreeSet` where Python had a `frozenset`, so it iterates in order.
    pub tools: BTreeSet<String>,
    /// Closing instruction of the handoff seed when the user said nothing during the switch.
    pub opening: String,
    /// What to do after answering words the user said during the switch ("" = nothing more).
    pub after_pending: String,
}

impl Mode {
    /// A mode with the Python default `after_pending=""`.
    pub fn new(
        id: ModeId,
        label: impl Into<String>,
        instructions: impl Into<String>,
        tools: impl IntoIterator<Item = impl Into<String>>,
        opening: impl Into<String>,
    ) -> Self {
        Self {
            id,
            label: label.into(),
            instructions: instructions.into(),
            tools: tools.into_iter().map(Into::into).collect(),
            opening: opening.into(),
            after_pending: String::new(),
        }
    }
}

// --- the catalogue (port of the rest of modes.py) ------------------------------------------------

pub const SWITCH_MODE: &str = "switch_mode";
pub const SEARCH_TRANSCRIPT: &str = "search_transcript";
pub const RECORD_EXAM_RESULT: &str = "record_exam_result";
pub const PRESENT: &str = "present";
pub const CLEAR_SCENE: &str = "clear_scene";
pub const POINT_AT: &str = "point_at";
pub const SHOW_RESULT: &str = "show_result";
pub const REPLAY_STEP: &str = "replay_step";
pub const SCENE_GUIDE_TOOL: &str = "scene_guide";
pub const IMPORT_DECK: &str = "import_deck";
pub const START_DECK: &str = "start_deck";
pub const NEXT_CARD: &str = "next_card";

/// `DEFAULT_MODE`.
pub const DEFAULT_MODE: ModeId = ModeId::Mentor;

/// `UnknownMode`: the mode id is not one Socra offers. `Display` is Python's `str(exc)`.
///
/// Rust: an error value, returned by `get_mode`; Python raised it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownMode(pub String);

impl std::fmt::Display for UnknownMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Unknown mode: {}", py_str_repr(&self.0))
    }
}

impl std::error::Error for UnknownMode {}

const SCENE_CHECK: &str = concat!(
    "After present returns completed, offer by voice a short check of 2 or 3 questions about ",
    "what the scene showed; never force it. If the user accepts, ask one question at a time, ",
    "give brief spoken feedback (correct, partial or incorrect) and call record_exam_result ",
    "after grading each answer. Before asking each question, call point_at with the scene objects ",
    "it is about; call it with an empty list when the question is not about anything specific. ",
    "A check may include one prediction question about a structure in the scene: point at it, ",
    "ask what will happen if an operation is applied, wait for the answer, then call show_result ",
    "and grade the answer against the outcome it returns. After an incorrect or partial answer, ",
    "offer to go over the related step again; if the user accepts, call replay_step with a new ",
    "short explanation of that step that addresses what they got wrong (never the step's original ",
    "words) and targets on the part they confused. ",
    "When the check ends or the user declines, call clear_scene and continue the conversation ",
    "normally. ",
);

/// `VOICE_RULES`: what every spoken reply must follow, in a project session and in a plain agent
/// session (Pi).
///
/// Rust: a function of the language; Python's constant read it at import (ADR-007).
pub fn voice_rules(language: Language) -> String {
    let name = language.name();
    format!(
        "Socra is a voice layer: your replies are spoken aloud, so keep them short and plain. \
         Always reply in {name}: Socra listens and speaks only \
         {name}, so a message that reads like another language was misheard; \
         ask the user to repeat it instead of switching language. "
    )
}

/// `PLAIN_AGENT_INSTRUCTIONS`: appended to a backend without modes (Pi); only the voice rules.
pub fn plain_agent_instructions(language: Language) -> String {
    format!(
        "{}When you change code, say in one or two plain sentences what you changed and \
         why; never read code, diffs or command output aloud, and skip tables and long lists.",
        voice_rules(language)
    )
}

const DECK_EXAM: &str = concat!(
    "When the user wants to be examined on an Anki deck (an .apkg file), find the file with your ",
    "tools and call import_deck with its full path. Say in one or two sentences which subdecks it ",
    "has, with their card counts, and ask which one to practise (or all of it); then call ",
    "start_deck, in review mode (the default, spaced repetition), and tell the user in one ",
    "sentence how many cards are due and how many are new. When start_deck returns nothing_due, ",
    "say so and when the next card is due, and offer to go through the whole deck with mode ",
    "cram, which does not change the schedule; use cram too whenever the user asks to go ",
    "through the whole deck. For each card call next_card and ask its question in your own spoken words ",
    "without changing its meaning; never reveal or hint at the card's answer before the user ",
    "answers. Grade the spoken answer against the card's answer, say briefly whether it was ",
    "right and, when it was not, what the answer is, and call record_exam_result with the card ",
    "id and its attempt number. Socra cannot show card pictures yet: when a question only makes ",
    "sense with its question_images, or question_missing_images is above zero (a picture the ",
    "import could not recover), say so in one sentence and call next_card with skip true and ",
    "the card's attempt. When answer_needs_picture is true the card has no text answer to grade against: skip it the same ",
    "way, until pictures can be shown. When answer_missing_images is above zero, grade only on ",
    "the answer's text. ",
    "Stop when next_card returns finished and say the score and, after a review session, how ",
    "many cards are due tomorrow, in one or two sentences. ",
);

fn common(language: Language) -> String {
    format!(
        "{}When the user asks to switch between the agent, mentor and exam modes, call the switch_mode \
         tool; Socra asks the user to confirm on screen. If the notes you were given lack a \
         detail, call search_transcript to look it up in the previous session.",
        voice_rules(language)
    )
}

/// `MODES` in `language`, in Python's order: agent, mentor, exam.
///
/// Rust: a function of the language (ADR-007).
pub fn mode_catalogue(language: Language) -> Vec<Mode> {
    let common = common(language);
    // The coding agent: no read-only rule and no scene tools. Permissions are the backend's own
    // (Claude Code asks the user on the page before a tool that changes something).
    let agent = Mode::new(
        ModeId::Agent,
        "Agent",
        format!(
            "You are working as a coding agent in the user's project. Make the changes the user \
             asks for with your normal tools. After a change, say in one or two plain sentences \
             what you changed and why; never read code, diffs or command output aloud. {common}"
        ),
        [SWITCH_MODE, SEARCH_TRANSCRIPT],
        concat!(
            "Say in one spoken sentence what you will work on, grounded in the context carried ",
            "over above, and wait for the user's go-ahead before changing any file.",
        ),
    );
    // Placeholder: the real mentor instructions belong to issue #18.
    let mentor = Mode::new(
        ModeId::Mentor,
        "Mentor",
        format!(
            "You are a mentor. Explain the user's project and the code in it so they \
             understand it. Read files as needed with the file reading and search tools, \
             not shell commands, and do not edit files or run commands \
             that change anything. When an explanation is about structure, a flow or data (how a \
             module or a request works in this project, a data structure or an algorithm), show \
             it: call scene_guide, then present a scene; otherwise just talk. \
             {SCENE_CHECK}{common}"
        ),
        [
            SWITCH_MODE,
            SEARCH_TRANSCRIPT,
            RECORD_EXAM_RESULT,
            SCENE_GUIDE_TOOL,
            PRESENT,
            CLEAR_SCENE,
            POINT_AT,
            SHOW_RESULT,
            REPLAY_STEP,
        ],
        concat!(
            "Now say, in one spoken sentence, what you understand the situation to be, ",
            "so the user can correct you. Do not start any work yet.",
        ),
    );
    let mut exam = Mode::new(
        ModeId::Exam,
        "Exam",
        format!(
            "You are examining the user orally about their project, or on an Anki deck they \
             give you. Ask one question at a \
             time, listen to the spoken answer, give brief spoken feedback, then ask the \
             next. After grading each answer, call record_exam_result with the question, a \
             verdict (correct, partial or incorrect) and a short note. Do not edit files. \
             To show the code or diagram a question refers to, call scene_guide then present; \
             never show the answer. \
             {DECK_EXAM}{SCENE_CHECK}{common}"
        ),
        [
            SWITCH_MODE,
            SEARCH_TRANSCRIPT,
            RECORD_EXAM_RESULT,
            SCENE_GUIDE_TOOL,
            PRESENT,
            CLEAR_SCENE,
            POINT_AT,
            SHOW_RESULT,
            REPLAY_STEP,
            IMPORT_DECK,
            START_DECK,
            NEXT_CARD,
        ],
        concat!(
            "Start the exam now: ask the first question right away, with at most a very short ",
            "lead-in, grounded in the context carried over above. Do not restate the situation.",
        ),
    );
    exam.after_pending =
        " Then continue the exam: ask the first question if you have not asked it yet.".to_string();
    vec![agent, mentor, exam]
}

/// `get_mode(mode_id)` in `language`: a copy of the mode, or `UnknownMode`.
pub fn get_mode_in(language: Language, mode_id: &str) -> Result<Mode, UnknownMode> {
    mode_catalogue(language)
        .into_iter()
        .find(|mode| mode.id.as_str() == mode_id)
        .ok_or_else(|| UnknownMode(mode_id.to_string()))
}

/// `MODES` in the process language (`SOCRA_LANGUAGE`, read once), like Python's import-time dict.
pub fn modes() -> &'static [Mode] {
    static MODES: OnceLock<Vec<Mode>> = OnceLock::new();
    MODES.get_or_init(|| mode_catalogue(language()))
}

/// `get_mode(mode_id)` in the process language.
///
/// Rust: returns `Result<_, UnknownMode>` where Python raised, and a reference into `modes()`.
pub fn get_mode(mode_id: &str) -> Result<&'static Mode, UnknownMode> {
    modes()
        .iter()
        .find(|mode| mode.id.as_str() == mode_id)
        .ok_or_else(|| UnknownMode(mode_id.to_string()))
}
