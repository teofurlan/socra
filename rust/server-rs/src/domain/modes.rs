//! Port of the `Mode` dataclass of `server/src/socra_server/domain/modes.py`.
//! The mode catalogue and the instruction texts stay in Python.

use std::collections::BTreeSet;

/// The id of a mode (`ModeId = Literal["agent", "mentor", "exam"]`).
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
