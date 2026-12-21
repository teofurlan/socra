//! Port of `server/src/socra_server/domain/agent.py`: pure domain types for agent mode.
//!
//! Rust: Python defaults are kept as `new` constructors that take the required fields only.

/// Whether a backend can run (`BackendState = Literal["ready", "not_configured", "unreachable"]`).
///
/// Rust: an enum, where Python used the three strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackendState {
    Ready,
    NotConfigured,
    Unreachable,
}

/// What the user picks and the page persists: a backend and one of its models.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSelection {
    pub backend: String,
    pub model: String,
}

impl AgentSelection {
    pub fn new(backend: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            backend: backend.into(),
            model: model.into(),
        }
    }
}

/// A model a backend offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOption {
    pub id: String,
    pub label: String,
}

impl ModelOption {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
        }
    }
}

/// A slash command or skill the open session accepts, as the composer lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOption {
    /// Without the leading slash.
    pub name: String,
    /// Python default: `""`.
    pub description: String,
    /// What to type after the name, e.g. `"<feature>"`. Python default: `""`.
    pub hint: String,
}

impl CommandOption {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            hint: String::new(),
        }
    }
}

/// Whether a backend can run now; `message` explains anything but ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendStatus {
    pub state: BackendState,
    /// Python default: `""`.
    pub message: String,
}

impl BackendStatus {
    pub fn new(state: BackendState) -> Self {
        Self {
            state,
            message: String::new(),
        }
    }

    pub fn with_message(state: BackendState, message: impl Into<String>) -> Self {
        Self {
            state,
            message: message.into(),
        }
    }

    /// True when the state is `Ready`.
    pub fn ready(&self) -> bool {
        self.state == BackendState::Ready
    }
}

/// A backend as shown in the selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendInfo {
    pub id: String,
    pub label: String,
    pub models: Vec<ModelOption>,
    pub status: BackendStatus,
    /// Python default: `false`.
    pub supports_modes: bool,
}

impl BackendInfo {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        models: Vec<ModelOption>,
        status: BackendStatus,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            models,
            status,
            supports_modes: false,
        }
    }
}

/// A tool call the backend's own rules want the user to approve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRequest {
    pub request_id: String,
    pub tool: String,
    pub title: String,
    /// Python default: `""`.
    pub detail: String,
}

impl PermissionRequest {
    pub fn new(
        request_id: impl Into<String>,
        tool: impl Into<String>,
        title: impl Into<String>,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            tool: tool.into(),
            title: title.into(),
            detail: String::new(),
        }
    }
}

// Events streamed while the agent answers one turn.

/// A piece of the reply text, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextDelta {
    pub text: String,
    /// True when the same text already came as `TextChunk`s (speech has it). Python default: `false`.
    pub spoken: bool,
}

impl TextDelta {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            spoken: false,
        }
    }
}

/// Part of a text block still being written, in order; only for speaking early.
/// The whole block still follows as a `TextDelta`, which the page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextChunk {
    pub text: String,
}

impl TextChunk {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into() }
    }
}

/// The agent is using a tool; shown on the page, never spoken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolActivity {
    pub tool: String,
    /// Python default: `""`.
    pub summary: String,
    /// File the tool acts on, when it names one; Socra records it as a fact. Python default: `""`.
    pub path: String,
}

impl ToolActivity {
    pub fn new(tool: impl Into<String>) -> Self {
        Self {
            tool: tool.into(),
            summary: String::new(),
            path: String::new(),
        }
    }
}

/// The turn finished; `text` is the full final reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyDone {
    pub text: String,
}

impl ReplyDone {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into() }
    }
}

/// The turn failed; the conversation may still accept another turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentError {
    pub message: String,
}

impl AgentError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// One event of a turn (`AgentEvent = TextChunk | TextDelta | ToolActivity | ReplyDone | AgentError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    TextChunk(TextChunk),
    TextDelta(TextDelta),
    ToolActivity(ToolActivity),
    ReplyDone(ReplyDone),
    AgentError(AgentError),
}

macro_rules! event_from {
    ($($variant:ident),+) => {$(
        impl From<$variant> for AgentEvent {
            fn from(event: $variant) -> Self {
                AgentEvent::$variant(event)
            }
        }
    )+};
}

event_from!(TextChunk, TextDelta, ToolActivity, ReplyDone, AgentError);
