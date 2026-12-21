//! Port of `server/src/socra_server/ports.py`: the interfaces adapters implement.
//!
//! Backends are chosen at runtime, so every trait is object-safe (`Box<dyn …>`, `Arc<dyn …>`).
//! Methods that do I/O return `Result<_, BoxError>`; `send` reports failure in its event stream
//! (`AgentError`), so it stays infallible.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::stream::BoxStream;
use serde_json::{Map, Value};

use crate::domain::agent::{
    AgentEvent, BackendStatus, CommandOption, ModelOption, PermissionRequest,
};
use crate::domain::modes::Mode;

/// Rust: the error type of every fallible port method; Python raised exceptions instead.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Synthesize text to WAV bytes.
pub trait SpeechSynthesizer: Send + Sync {
    /// Return raw WAV bytes for the given text.
    fn synthesize(&self, text: &str) -> Result<Vec<u8>, BoxError>;
}

/// Transcribe WAV bytes to text.
pub trait SpeechRecognizer: Send + Sync {
    /// Return the verbatim transcript; an empty string when the audio is silent.
    /// The Python default of `prompt` was `""`.
    fn transcribe(&self, wav_bytes: &[u8], prompt: &str) -> Result<String, BoxError>;
}

/// Ask the user about a tool call; `true` allows it, `false` denies it.
///
/// Rust: Python called the object itself (`__call__`); here the method is `decide`. Any async closure
/// `Fn(PermissionRequest) -> impl Future<Output = bool>` is a `PermissionDecider`.
#[async_trait]
pub trait PermissionDecider: Send + Sync {
    async fn decide(&self, request: PermissionRequest) -> bool;
}

#[async_trait]
impl<F, Fut> PermissionDecider for F
where
    F: Fn(PermissionRequest) -> Fut + Send + Sync,
    Fut: Future<Output = bool> + Send,
{
    async fn decide(&self, request: PermissionRequest) -> bool {
        self(request).await
    }
}

/// One agent session in one working folder.
#[async_trait]
pub trait AgentConversation: Send + Sync {
    /// Rust: infallible; a failure is an `AgentError` event, as in Python.
    /// Send one user turn and stream its events; the stream ends after `ReplyDone` or `AgentError`.
    fn send(&self, text: &str) -> BoxStream<'_, AgentEvent>;

    /// Stop the turn in progress, if any.
    async fn interrupt(&self) -> Result<(), BoxError>;

    /// Slash commands and skills this session accepts as text; empty when it lists none.
    async fn commands(&self) -> Result<Vec<CommandOption>, BoxError>;

    async fn close(&self) -> Result<(), BoxError>;
}

/// What Socra's own tools do inside an agent session (see `socra_tools`).
#[async_trait]
pub trait SocraToolbox: Send + Sync {
    /// Ask the user to confirm a switch to `target`; returns text for the agent.
    async fn switch_mode(&self, target: &str) -> Result<String, BoxError>;

    /// Record a verdict; with `card` it also grades that deck card (a miss comes back later).
    /// `attempt` is the ask of that card the verdict answers; another one is refused.
    /// Python defaults: `card=""`, `attempt=None`.
    async fn record_exam_result(
        &self,
        question: &str,
        verdict: &str,
        note: &str,
        card: &str,
        attempt: Option<i64>,
    ) -> Result<String, BoxError>;

    /// Import an Anki package; returns JSON text with the deck id and its subdecks.
    async fn import_deck(&self, path: &str) -> Result<String, BoxError>;

    /// Start an exam on an imported deck or one of its subdecks: `review` (due cards, then up to
    /// `new_limit` new ones, scheduled) or `cram` (all cards, no schedule); returns JSON text.
    /// Python defaults: `subdeck=""`, `mode="review"`, `new_limit=20`.
    async fn start_deck(
        &self,
        deck: &str,
        subdeck: &str,
        mode: &str,
        new_limit: i64,
    ) -> Result<String, BoxError>;

    /// Draw the next card of the deck exam, or its score at the end; `skip` drops the ungraded
    /// card drawn before instead of asking it again, and `attempt` names the draw to drop (another
    /// one refuses the skip). Returns JSON text; a finished review session also reports
    /// `due_tomorrow`. Python defaults: `skip=False`, `attempt=None`.
    async fn next_card(&self, skip: bool, attempt: Option<i64>) -> Result<String, BoxError>;

    /// Hits (`turn`, `role`, `snippet`) from the previous session's transcript.
    async fn search_transcript(&self, query: &str, limit: i64) -> Result<Vec<Value>, BoxError>;

    /// Play a narrated scene on the page; returns how it ended, as text for the agent.
    async fn present(&self, scene: &Value) -> Result<String, BoxError>;

    /// Remove the finished scene from the page; returns text for the agent.
    async fn clear_scene(&self) -> Result<String, BoxError>;

    /// Highlight objects of the finished scene on the page; returns text for the agent.
    async fn point_at(&self, targets: &Value) -> Result<String, BoxError>;

    /// Apply one structure operation to the finished scene on the page; returns its outcome.
    async fn show_result(&self, args: &Value) -> Result<String, BoxError>;

    /// Play one step of the finished scene again with a new explanation; returns how it ended.
    async fn replay_step(&self, args: &Value) -> Result<String, BoxError>;
}

/// An agent Socra can drive (Claude Code first; Pi or a direct API later).
#[async_trait]
pub trait AgentBackend: Send + Sync {
    // Rust: `id`, `label`, `supports_modes` and `models` are methods; Python had attributes.
    fn id(&self) -> &str;

    fn label(&self) -> &str;

    /// True when `open` honours `mode` and `toolbox` (instructions plus Socra tools).
    fn supports_modes(&self) -> bool;

    fn models(&self) -> Vec<ModelOption>;

    /// Report whether the backend can run now, without starting a session.
    ///
    /// Rust: fallible. Python implementations report most problems in the returned status but may also raise;
    /// the `BackendRegistry` turns a raised error into an unreachable status. Hence fallible here.
    async fn check(&self) -> Result<BackendStatus, BoxError>;

    /// Start a conversation; `decide_permission` answers tool calls that need approval.
    ///
    /// `mode` and `toolbox` are passed only when `supports_modes` is true. Python defaults: `None`.
    async fn open(
        &self,
        model: &str,
        cwd: &Path,
        decide_permission: Arc<dyn PermissionDecider>,
        mode: Option<&Mode>,
        toolbox: Option<Arc<dyn SocraToolbox>>,
    ) -> Result<Box<dyn AgentConversation>, BoxError>;
}

/// Turns a graded answer into the card's next schedule (an opaque, JSON-safe map).
pub trait ReviewScheduler: Send + Sync {
    /// The schedule after answering at `now`; `schedule` is `None` for a new card.
    /// A malformed schedule starts the card over as new. Fails on an unknown verdict
    /// (the Python scheduler raised `ValueError`).
    fn review(
        &self,
        schedule: Option<&Map<String, Value>>,
        verdict: &str,
        now: DateTime<Utc>,
    ) -> Result<Map<String, Value>, BoxError>;

    /// When the card is due; `None` for a new card (no schedule or a malformed one).
    fn due_or_none(&self, schedule: Option<&Map<String, Value>>) -> Option<DateTime<Utc>>;
}
