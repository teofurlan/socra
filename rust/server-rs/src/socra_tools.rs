//! Port of `server/src/socra_server/socra_tools.py`: Socra's own tools for an agent session,
//! defined once for every backend that can host them.
//!
//! A [`ToolSpec`] is backend-neutral: an id, a description, a JSON schema and a handler that
//! talks to a [`SocraToolbox`]. A backend adapter wraps the specs its mode lists. To add a tool,
//! append a spec to [`tool_specs_in`] and list its id in the modes that expose it
//! (`domain/modes.rs`).
//!
//! The handlers coerce the agent's JSON with Python's rules (`str(x)`, `int(x)`, truthiness,
//! `str.strip()`), which live in [`crate::pyfmt`]. The `scene_guide` tool answers in the language
//! the agent replies in (ADR-007), so the catalogue is built for a [`Language`]; [`tool_specs`]
//! and [`specs_for`] use the process language, like Python's import-time constant.
//!
//! // Rust: where a difference from Python is intended it is marked `// Rust:`; the list is in
//! `README.md` ("Differences from Python").

use std::future::Future;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use futures::future::BoxFuture;
use serde_json::{Map, Value, json};

use crate::domain::decks::{DEFAULT_NEW_LIMIT, MAX_NEW_LIMIT};
use crate::domain::modes::{
    CLEAR_SCENE, IMPORT_DECK, Mode, NEXT_CARD, POINT_AT, PRESENT, RECORD_EXAM_RESULT, REPLAY_STEP,
    SCENE_GUIDE_TOOL, SEARCH_TRANSCRIPT, SHOW_RESULT, START_DECK, SWITCH_MODE,
};
use crate::domain::scene::{PRESENT_PURPOSE, PRESENT_SUMMARY};
use crate::domain::scene_guide::{TOPICS, scene_guide_in};
use crate::domain::speech::{Language, language};
use crate::ports::{BoxError, SocraToolbox};
use crate::pyfmt::{PyInt, py_int, py_is_int, py_str, py_strip, py_truthy};

pub const VERDICTS: [&str; 3] = ["correct", "partial", "incorrect"];
pub const SEARCH_LIMIT: i64 = 5;
const NO_DECKS: &str = "Decks are not available in this session.";
const NOT_EXAM_MODE: &str =
    "The deck exam belongs to Exam mode; nothing was changed. Switch to Exam mode to continue it.";
const BAD_VERDICT: &str = "The verdict must be one of: correct, partial or incorrect.";
const BAD_ATTEMPT_RECORD: &str =
    "The attempt must be the whole number next_card gave; nothing was recorded.";
const BAD_ATTEMPT_SKIP: &str =
    "The attempt must be the whole number next_card gave; nothing was skipped.";

/// What a tool does with the agent's JSON arguments (`ToolHandler`).
///
/// Rust: an `Arc`ed async closure over a `serde_json` object; Python's was `dict[str, Any]`.
pub type ToolHandler = Arc<
    dyn for<'a> Fn(
            &'a dyn SocraToolbox,
            &'a Map<String, Value>,
        ) -> BoxFuture<'a, Result<String, BoxError>>
        + Send
        + Sync,
>;

/// One tool: backend-neutral, so each backend adapter wraps it its own way.
///
/// Rust: the schema is a `serde_json::Value` (key order kept) and the handler a `ToolHandler`.
#[derive(Clone)]
pub struct ToolSpec {
    pub id: &'static str,
    pub description: String,
    pub schema: Value,
    pub handler: ToolHandler,
}

impl std::fmt::Debug for ToolSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolSpec")
            .field("id", &self.id)
            .field("description", &self.description)
            .field("schema", &self.schema)
            .finish_non_exhaustive()
    }
}

impl ToolSpec {
    /// Run the handler: `await spec.handler(toolbox, args)` in Python.
    pub async fn call(
        &self,
        toolbox: &dyn SocraToolbox,
        args: &Map<String, Value>,
    ) -> Result<String, BoxError> {
        (self.handler)(toolbox, args).await
    }
}

fn handler<F>(f: F) -> ToolHandler
where
    F: for<'a> Fn(
            &'a dyn SocraToolbox,
            &'a Map<String, Value>,
        ) -> BoxFuture<'a, Result<String, BoxError>>
        + Send
        + Sync
        + 'static,
{
    Arc::new(f)
}

// --- argument coercion ---------------------------------------------------------------------------

/// `str(args.get(key, default))`.
fn str_arg(args: &Map<String, Value>, key: &str, default: &str) -> String {
    args.get(key).map_or_else(|| default.to_string(), py_str)
}

/// `str(args.get(key) or default)`.
fn str_or(args: &Map<String, Value>, key: &str, default: &str) -> String {
    match args.get(key) {
        Some(value) if py_truthy(value) => py_str(value),
        _ => default.to_string(),
    }
}

/// What `try: int(x) except (TypeError, ValueError): <refusal>` gives: the number, or `None` for
/// the refusal. Any other exception would escape, as in Python.
fn int_or_refusal(value: &Value) -> Result<Option<PyInt>, BoxError> {
    match py_int(value) {
        Ok(number) => Ok(Some(number)),
        Err(error) if error.is_type_or_value_error() => Ok(None),
        Err(error) => Err(Box::new(error)),
    }
}

/// `attempt is None or attempt == ""`.
fn attempt_absent(attempt: Option<&Value>) -> bool {
    match attempt {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(_) => false,
    }
}

/// The `attempt` the agent gave as the port's `i64`: `Ok(Some(n))`, or `Ok(None)` when Python
/// would answer with the refusal (not a whole number).
///
/// Rust: an int beyond `i64` is refused with the same text; Python passes it on, and the deck
/// session refuses it as the draw of another ask. The port trait takes `Option<i64>`.
fn attempt_number(attempt: &Value) -> Result<Option<i64>, BoxError> {
    Ok(match int_or_refusal(attempt)? {
        Some(PyInt::Fits(n)) => Some(n),
        Some(PyInt::Huge { .. }) | None => None,
    })
}

// --- handlers ------------------------------------------------------------------------------------

fn switch_mode<'a>(
    toolbox: &'a dyn SocraToolbox,
    args: &'a Map<String, Value>,
) -> BoxFuture<'a, Result<String, BoxError>> {
    Box::pin(async move { toolbox.switch_mode(&str_arg(args, "mode", "")).await })
}

fn record_exam_result<'a>(
    toolbox: &'a dyn SocraToolbox,
    args: &'a Map<String, Value>,
) -> BoxFuture<'a, Result<String, BoxError>> {
    Box::pin(async move {
        let verdict = str_arg(args, "verdict", "");
        if !VERDICTS.contains(&verdict.as_str()) {
            return Ok(BAD_VERDICT.to_string());
        }
        let question = str_arg(args, "question", "");
        let note = str_arg(args, "note", "");
        let card = py_strip(&str_or(args, "card", "")).to_string();
        if !card.is_empty() {
            let attempt = args.get("attempt");
            if attempt_absent(attempt) {
                return toolbox
                    .record_exam_result(&question, &verdict, &note, &card, None)
                    .await;
            }
            // INFALLIBLE: `attempt_absent` is false only for `Some`.
            let Some(number) = attempt_number(attempt.unwrap_or(&Value::Null))? else {
                return Ok(BAD_ATTEMPT_RECORD.to_string());
            };
            return toolbox
                .record_exam_result(&question, &verdict, &note, &card, Some(number))
                .await;
        }
        toolbox
            .record_exam_result(&question, &verdict, &note, "", None)
            .await
    })
}

fn import_deck<'a>(
    toolbox: &'a dyn SocraToolbox,
    args: &'a Map<String, Value>,
) -> BoxFuture<'a, Result<String, BoxError>> {
    Box::pin(async move { toolbox.import_deck(&str_arg(args, "path", "")).await })
}

fn start_deck<'a>(
    toolbox: &'a dyn SocraToolbox,
    args: &'a Map<String, Value>,
) -> BoxFuture<'a, Result<String, BoxError>> {
    Box::pin(async move {
        // Rust: an int beyond `i64` is clamped to `i64::MIN`/`i64::MAX`; the deck session clamps
        // it to 0..=MAX_NEW_LIMIT anyway.
        let new_limit = match args.get("new_limit") {
            None => DEFAULT_NEW_LIMIT,
            Some(value) => int_or_refusal(value)?.map_or(DEFAULT_NEW_LIMIT, PyInt::saturating_i64),
        };
        toolbox
            .start_deck(
                &str_arg(args, "deck", ""),
                &str_or(args, "subdeck", ""),
                &str_or(args, "mode", "review"),
                new_limit,
            )
            .await
    })
}

fn next_card<'a>(
    toolbox: &'a dyn SocraToolbox,
    args: &'a Map<String, Value>,
) -> BoxFuture<'a, Result<String, BoxError>> {
    Box::pin(async move {
        if args.get("skip") != Some(&Value::Bool(true)) {
            return toolbox.next_card(false, None).await;
        }
        let attempt = args.get("attempt");
        if attempt_absent(attempt) {
            return toolbox.next_card(true, None).await;
        }
        // INFALLIBLE: `attempt_absent` is false only for `Some`.
        let Some(number) = attempt_number(attempt.unwrap_or(&Value::Null))? else {
            return Ok(BAD_ATTEMPT_SKIP.to_string());
        };
        toolbox.next_card(true, Some(number)).await
    })
}

/// One hit field as `f"{h.field}"` writes it.
fn hit_field(hit: &Value, field: &str) -> Result<String, BoxError> {
    // Rust: a hit is a JSON object; Python's is a `TranscriptHit`, so a missing field is an
    // `AttributeError` there and an error here.
    hit.get(field)
        .map(py_str)
        .ok_or_else(|| -> BoxError { format!("a transcript hit has no field '{field}'").into() })
}

fn search_transcript<'a>(
    toolbox: &'a dyn SocraToolbox,
    args: &'a Map<String, Value>,
) -> BoxFuture<'a, Result<String, BoxError>> {
    Box::pin(async move {
        // `limit if isinstance(limit, int) and limit > 0 else SEARCH_LIMIT`; a bool is an int.
        // Rust: the port takes an `i64`, so `True` arrives as 1 and an int beyond `i64` is clamped.
        let limit = match args.get("limit") {
            Some(value) if py_is_int(value) => match py_int(value) {
                Ok(number) if number.saturating_i64() > 0 => number.saturating_i64(),
                _ => SEARCH_LIMIT,
            },
            _ => SEARCH_LIMIT,
        };
        let hits = toolbox
            .search_transcript(&str_arg(args, "query", ""), limit)
            .await?;
        if hits.is_empty() {
            return Ok("No matches in the previous session's transcript.".to_string());
        }
        let lines = hits
            .iter()
            .map(|hit| {
                Ok(format!(
                    "turn {} ({}): {}",
                    hit_field(hit, "turn")?,
                    hit_field(hit, "role")?,
                    hit_field(hit, "snippet")?
                ))
            })
            .collect::<Result<Vec<String>, BoxError>>()?;
        Ok(lines.join("\n"))
    })
}

fn present<'a>(
    toolbox: &'a dyn SocraToolbox,
    args: &'a Map<String, Value>,
) -> BoxFuture<'a, Result<String, BoxError>> {
    // Rust: a missing key is `null`, as Python's `args.get` gives `None`.
    Box::pin(async move {
        toolbox
            .present(args.get("scene").unwrap_or(&Value::Null))
            .await
    })
}

fn clear_scene<'a>(
    toolbox: &'a dyn SocraToolbox,
    _args: &'a Map<String, Value>,
) -> BoxFuture<'a, Result<String, BoxError>> {
    Box::pin(async move { toolbox.clear_scene().await })
}

fn point_at<'a>(
    toolbox: &'a dyn SocraToolbox,
    args: &'a Map<String, Value>,
) -> BoxFuture<'a, Result<String, BoxError>> {
    Box::pin(async move {
        toolbox
            .point_at(args.get("targets").unwrap_or(&Value::Null))
            .await
    })
}

fn show_result<'a>(
    toolbox: &'a dyn SocraToolbox,
    args: &'a Map<String, Value>,
) -> BoxFuture<'a, Result<String, BoxError>> {
    Box::pin(async move { toolbox.show_result(&Value::Object(args.clone())).await })
}

fn replay_step<'a>(
    toolbox: &'a dyn SocraToolbox,
    args: &'a Map<String, Value>,
) -> BoxFuture<'a, Result<String, BoxError>> {
    Box::pin(async move { toolbox.replay_step(&Value::Object(args.clone())).await })
}

/// The `scene_guide` tool: the guide in `language`, without touching the toolbox.
fn scene_guide_tool(language: Language) -> ToolHandler {
    handler(move |_toolbox, args| {
        let topic = match args.get("topic") {
            Some(Value::String(topic)) => topic.clone(),
            _ => String::new(),
        };
        Box::pin(async move { Ok(scene_guide_in(language, &topic)) })
    })
}

// --- the catalogue -------------------------------------------------------------------------------

fn spec(
    id: &'static str,
    description: impl Into<String>,
    schema: Value,
    handler: ToolHandler,
) -> ToolSpec {
    ToolSpec {
        id,
        description: description.into(),
        schema,
        handler,
    }
}

/// `TOOL_SPECS` for an agent that replies in `language`, in Python's order.
/// Rust: the language is an argument; Python's constant read it at import. Only the
/// `scene_guide` handler depends on the language; no description or schema does.
pub fn tool_specs_in(language: Language) -> Vec<ToolSpec> {
    vec![
        spec(
            SWITCH_MODE,
            concat!(
                "Ask to switch this project session to another mode. Use it when the user asks to ",
                "be examined or to be mentored, or to go back to coding. Socra shows the user a ",
                "confirmation and switches only if they accept, so say you asked and wait.",
            ),
            json!({
                "type": "object",
                "properties": {"mode": {"type": "string", "enum": ["agent", "mentor", "exam"]}},
                "required": ["mode"],
            }),
            handler(switch_mode),
        ),
        spec(
            SEARCH_TRANSCRIPT,
            concat!(
                "Search the previous session's transcript for a word or phrase when the handoff ",
                "notes lack a detail.",
            ),
            json!({
                "type": "object",
                "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}},
                "required": ["query"],
            }),
            handler(search_transcript),
        ),
        spec(
            RECORD_EXAM_RESULT,
            concat!(
                "Record the verdict on one answer to an exam or check question after grading it. For a ",
                "deck card, pass its id as card and the attempt number next_card gave with it: a partial or ",
                "incorrect card is asked again later, and a verdict for an earlier draw of the card (this exam ",
                "or a previous one) is refused.",
            ),
            json!({
                "type": "object",
                "properties": {
                    "question": {"type": "string"},
                    "verdict": {"type": "string", "enum": VERDICTS},
                    "note": {"type": "string"},
                    "card": {"type": "string", "description": "Id of the deck card graded, from next_card"},
                    "attempt": {"type": "integer", "description": "The attempt of that card, from next_card"},
                },
                "required": ["question", "verdict"],
            }),
            handler(record_exam_result),
        ),
        spec(
            SCENE_GUIDE_TOOL,
            concat!(
                "Call before present. Returns how to write a narrated scene (rules, format, primitives) ",
                "and an example. topic is code to explain a module, flow or function of the project, or ",
                "concept to explain a programming concept.",
            ),
            json!({
                "type": "object",
                "properties": {"topic": {"type": "string", "enum": TOPICS}},
                "required": ["topic"],
            }),
            scene_guide_tool(language),
        ),
        spec(
            PRESENT,
            format!("{PRESENT_PURPOSE} {PRESENT_SUMMARY}"),
            json!({
                "type": "object",
                "properties": {"scene": {"type": "object", "description": "The narrated scene to play."}},
                "required": ["scene"],
            }),
            handler(present),
        ),
        spec(
            CLEAR_SCENE,
            concat!(
                "Removes the finished scene from the user's screen. Call it when the check after a ",
                "scene ends or is declined. A scene that is still playing is not removed.",
            ),
            json!({"type": "object", "properties": {}}),
            handler(clear_scene),
        ),
        spec(
            POINT_AT,
            concat!(
                "Highlights objects of the finished scene on the user's screen while you ask about them. ",
                "Call it right before asking each check question; an empty list removes the highlight. ",
                "Object ids must be code, diagram or structure objects of the scene you presented. Parts: a diagram node id; in a ",
                "structure cell:<index>, bucket:<b>, entry:<b>:<pos> or node:<key>; code uses lines ",
                "[start, end] (1-based). Invalid targets come back as errors and nothing is highlighted.",
            ),
            json!({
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
            }),
            handler(point_at),
        ),
        spec(
            SHOW_RESULT,
            concat!(
                "Shows the real outcome of one operation on a structure of the finished scene, animated on ",
                "the user's screen, for a prediction question. Ask the question first (point_at the structure, ",
                "say what will be done, e.g. insert 12), wait for the answer, then call this and grade the ",
                "answer against the outcome text it returns. object is the structure's id; op is an ",
                "operation like a scene cue uses for that kind: array set {index, value}, swap or compare ",
                "{indexes}, highlight {indexes}; stack push {value} or pop; queue enqueue {value} or ",
                "dequeue; hashTable and tree insert, lookup {key} (also remove for hashTable, highlight ",
                "for tree). It applies to what is on screen now, so calls chain. Invalid input comes back ",
                "as errors and nothing is shown.",
            ),
            json!({
                "type": "object",
                "properties": {
                    "object": {"type": "string", "description": "Id of a structure object of the scene"},
                    "op": {
                        "type": "object",
                        "properties": {
                            "action": {"type": "string", "description": "Operation name, e.g. \"insert\""},
                            "params": {"type": "object", "description": "Its params, e.g. {\"key\": 12}"},
                        },
                        "required": ["action"],
                    },
                },
                "required": ["object", "op"],
            }),
            handler(show_result),
        ),
        spec(
            REPLAY_STEP,
            concat!(
                "Goes over one step of the finished scene again: its picture is shown again and you say a NEW ",
                "short explanation of it. Use it when the user accepts your offer to see the related step ",
                "again after a miss. step is a step id of the scene (an unknown id comes back with the valid ",
                "ones). say is required: what you will say, written for what this user got wrong, never the ",
                "step's original words (that is rejected). targets, optional, highlights the part they ",
                "confused, same shape as point_at, checked before anything plays. Returns once it has ",
                "played, or stopped.",
            ),
            json!({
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
            }),
            handler(replay_step),
        ),
        spec(
            IMPORT_DECK,
            concat!(
                "Imports an Anki deck (.apkg) so you can examine the user on its cards. path is the ",
                "file's full path; find it with your tools. Importing the same file again is instant. ",
                "Returns the deck id, its card count and its subdecks (path and cards), or an error.",
            ),
            json!({
                "type": "object",
                "properties": {"path": {"type": "string", "description": "Full path of the .apkg file"}},
                "required": ["path"],
            }),
            handler(import_deck),
        ),
        spec(
            START_DECK,
            concat!(
                "Starts an exam on an imported deck; missed cards are asked again later. subdeck is a path ",
                "from import_deck (Parent::Child) and includes every deck below it; omit it for the whole ",
                "deck. mode review (the default) is spaced repetition: it asks the cards due now, then up ",
                "to new_limit new ones (default 20), and schedules each answer; the reply gives due and ",
                "new counts. When nothing is due it does not start an exam and returns status nothing_due ",
                "with the card count and next_due (ISO time). mode cram asks every card in random order ",
                "and never changes the schedule. Replaces any deck exam in progress.",
            ),
            json!({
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
            }),
            handler(start_deck),
        ),
        spec(
            NEXT_CARD,
            concat!(
                "Draws the next card of the deck exam: card id, question, answer (only for grading; never ",
                "say it before the user answers), question_images and answer_images (deck:<id>/<file> ",
                "names of the card's pictures), question_missing_images and answer_missing_images (pictures ",
                "the import could not recover), answer_needs_picture (the answer has no text, so it cannot ",
                "be graded), attempt (pass it to record_exam_result), position of total and whether it is ",
                "a retry. A card drawn ",
                "and not graded comes back at the end; pass skip true and that card's attempt to drop it ",
                "instead (a card you cannot ask): a skip for an earlier draw is refused. Returns finished ",
                "with the score when no card is left; after a review session it also gives due_tomorrow, ",
                "the number of the subdeck's cards due within the next 24 hours.",
            ),
            json!({
                "type": "object",
                "properties": {
                    "skip": {"type": "boolean", "description": "Drop the ungraded card just drawn instead of asking it again later"},
                    "attempt": {"type": "integer", "description": "With skip: the attempt of the card to drop, from next_card"},
                },
            }),
            handler(next_card),
        ),
    ]
}

/// `TOOL_SPECS` in the process language (`SOCRA_LANGUAGE`, read once).
///
/// Rust: a function over a `OnceLock`, since the specs are built at first use, not at import.
pub fn tool_specs() -> &'static [ToolSpec] {
    static SPECS: OnceLock<Vec<ToolSpec>> = OnceLock::new();
    SPECS.get_or_init(|| tool_specs_in(language()))
}

/// `specs_for(mode)` over a given catalogue: the specs whose id the mode lists, in catalogue order.
pub fn specs_in<'a>(specs: &'a [ToolSpec], mode: &Mode) -> Vec<&'a ToolSpec> {
    specs
        .iter()
        .filter(|spec| mode.tools.contains(spec.id))
        .collect()
}

/// `specs_for(mode)`: the process-language specs the mode exposes, in catalogue order.
pub fn specs_for(mode: &Mode) -> Vec<&'static ToolSpec> {
    specs_in(tool_specs(), mode)
}

// --- the callback toolbox ------------------------------------------------------------------------

/// An async callback: `Callable[[A], Awaitable[R]]`. Build one with [`callback`].
///
/// Rust: a boxed closure that owns its arguments and returns a `Result`.
pub type Callback<A, R> = Box<dyn Fn(A) -> BoxFuture<'static, Result<R, BoxError>> + Send + Sync>;

/// Box an async closure as a [`Callback`].
pub fn callback<A, R, F, Fut>(f: F) -> Callback<A, R>
where
    F: Fn(A) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<R, BoxError>> + Send + 'static,
{
    Box::new(move |argument| Box::pin(f(argument)))
}

/// The deck tools of a `DeckSession`, which `CallbackToolbox.decks` uses duck-typed in Python.
///
/// Rust: a trait, since the methods are no longer found by name at run time.
#[async_trait]
pub trait DeckTools: Send + Sync {
    /// Grade a drawn card: `(accepted, text for the agent)`. A refused verdict changes nothing.
    /// `attempt`, when given, must be the ask the card is waiting on.
    async fn grade(
        &self,
        card_id: &str,
        verdict: &str,
        attempt: Option<i64>,
    ) -> Result<(bool, String), BoxError>;

    /// Import an Anki package; returns JSON text.
    async fn import_deck(&self, path: &str) -> Result<String, BoxError>;

    /// Start an exam; returns JSON text. Python defaults: `subdeck=""`, `mode="review"`,
    /// `new_limit=DEFAULT_NEW_LIMIT`.
    async fn start_deck(
        &self,
        deck_id: &str,
        subdeck: &str,
        mode: &str,
        new_limit: i64,
    ) -> Result<String, BoxError>;

    /// Draw the next card, or the score at the end; returns JSON text.
    async fn next_card(&self, skip: bool, attempt: Option<i64>) -> Result<String, BoxError>;
}

/// A toolbox built from async callbacks, so the app wires it without a type of its own.
///
/// Rust: the callbacks are boxed closures and `decks` an `Option<Arc<dyn DeckTools>>`.
pub struct CallbackToolbox {
    pub switch: Callback<String, String>,
    pub record: Callback<(String, String, String), String>,
    pub search: Callback<(String, i64), Vec<Value>>,
    pub play: Callback<Value, String>,
    pub clear: Callback<(), String>,
    pub point: Callback<Value, String>,
    pub show: Callback<Value, String>,
    pub replay: Callback<Value, String>,
    /// The deck tools (`DeckSession`); a session without them answers that decks are unavailable.
    pub decks: Option<Arc<dyn DeckTools>>,
    /// The mode the session is in now. The deck exam survives a mode switch, so the deck tools
    /// answer only in Exam mode (a mode that lists `record_exam_result` could grade its cards).
    /// `None`: no restriction. A callback that returns `None` counts as outside Exam mode, as in
    /// Python (`None != "exam"`).
    pub mode: Option<Box<dyn Fn() -> Option<String> + Send + Sync>>,
}

impl CallbackToolbox {
    /// A toolbox without decks and without a mode restriction (the Python defaults).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        switch: Callback<String, String>,
        record: Callback<(String, String, String), String>,
        search: Callback<(String, i64), Vec<Value>>,
        play: Callback<Value, String>,
        clear: Callback<(), String>,
        point: Callback<Value, String>,
        show: Callback<Value, String>,
        replay: Callback<Value, String>,
    ) -> Self {
        Self {
            switch,
            record,
            search,
            play,
            clear,
            point,
            show,
            replay,
            decks: None,
            mode: None,
        }
    }

    pub fn with_decks(mut self, decks: Arc<dyn DeckTools>) -> Self {
        self.decks = Some(decks);
        self
    }

    pub fn with_mode(mut self, mode: impl Fn() -> Option<String> + Send + Sync + 'static) -> Self {
        self.mode = Some(Box::new(mode));
        self
    }

    fn outside_exam(&self) -> bool {
        self.mode
            .as_ref()
            .is_some_and(|mode| mode().as_deref() != Some("exam"))
    }

    async fn record_text(
        &self,
        question: &str,
        verdict: &str,
        note: &str,
    ) -> Result<String, BoxError> {
        (self.record)((question.to_string(), verdict.to_string(), note.to_string())).await
    }
}

#[async_trait]
impl SocraToolbox for CallbackToolbox {
    async fn switch_mode(&self, target: &str) -> Result<String, BoxError> {
        (self.switch)(target.to_string()).await
    }

    async fn record_exam_result(
        &self,
        question: &str,
        verdict: &str,
        note: &str,
        card: &str,
        attempt: Option<i64>,
    ) -> Result<String, BoxError> {
        if card.is_empty() {
            return self.record_text(question, verdict, note).await;
        }
        let Some(decks) = &self.decks else {
            return Ok(format!(
                "{} {NO_DECKS}",
                self.record_text(question, verdict, note).await?
            ));
        };
        if self.outside_exam() {
            return Ok(NOT_EXAM_MODE.to_string());
        }
        // Grade first: a card that was not drawn, or was graded already, records nothing.
        let (accepted, graded) = decks.grade(card, verdict, attempt).await?;
        if !accepted {
            return Ok(graded);
        }
        Ok(format!(
            "{} {graded}",
            self.record_text(question, verdict, note).await?
        ))
    }

    async fn import_deck(&self, path: &str) -> Result<String, BoxError> {
        match &self.decks {
            Some(_) if self.outside_exam() => Ok(NOT_EXAM_MODE.to_string()),
            Some(decks) => decks.import_deck(path).await,
            None => Ok(NO_DECKS.to_string()),
        }
    }

    async fn start_deck(
        &self,
        deck: &str,
        subdeck: &str,
        mode: &str,
        new_limit: i64,
    ) -> Result<String, BoxError> {
        let Some(decks) = &self.decks else {
            return Ok(NO_DECKS.to_string());
        };
        if self.outside_exam() {
            return Ok(NOT_EXAM_MODE.to_string());
        }
        decks.start_deck(deck, subdeck, mode, new_limit).await
    }

    async fn next_card(&self, skip: bool, attempt: Option<i64>) -> Result<String, BoxError> {
        match &self.decks {
            Some(_) if self.outside_exam() => Ok(NOT_EXAM_MODE.to_string()),
            Some(decks) => decks.next_card(skip, attempt).await,
            None => Ok(NO_DECKS.to_string()),
        }
    }

    async fn search_transcript(&self, query: &str, limit: i64) -> Result<Vec<Value>, BoxError> {
        (self.search)((query.to_string(), limit)).await
    }

    async fn present(&self, scene: &Value) -> Result<String, BoxError> {
        (self.play)(scene.clone()).await
    }

    async fn clear_scene(&self) -> Result<String, BoxError> {
        (self.clear)(()).await
    }

    async fn point_at(&self, targets: &Value) -> Result<String, BoxError> {
        (self.point)(targets.clone()).await
    }

    async fn show_result(&self, args: &Value) -> Result<String, BoxError> {
        (self.show)(args.clone()).await
    }

    async fn replay_step(&self, args: &Value) -> Result<String, BoxError> {
        (self.replay)(args.clone()).await
    }
}
