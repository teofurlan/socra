//! Helpers shared by `socra_tools.rs` and `socra_tools_matrix.rs`: the recording toolbox and
//! the logging callbacks.

#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{Map, Value, json};
use server_rs::ports::{BoxError, SocraToolbox};
use server_rs::socra_tools::{ToolSpec, callback};

pub fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

/// What a handler answers for `args`; a toolbox error fails the test.
pub async fn run(spec: &ToolSpec, toolbox: &dyn SocraToolbox, args: Value) -> String {
    spec.call(toolbox, &object(args))
        .await
        .expect("the handler succeeds")
}

/// The pytest `RecordingToolbox` and the matrix's recording toolbox in one: every method of the
/// trait, recording `[method, arg, ...]` with every default filled in, in call order.
pub struct Fake {
    calls: Mutex<Vec<Value>>,
    hits: Vec<Value>,
    reply: fn(&str) -> String,
    fail: bool,
}

/// The short words the pytest fake answers with.
pub fn words(method: &str) -> String {
    match method {
        "switch_mode" => "asked",
        "record_exam_result" => "recorded",
        "clear_scene" => "cleared",
        "point_at" => "pointed",
        "show_result" => "shown",
        "replay_step" => "replayed",
        other => return format!("ret:{other}"),
    }
    .to_string()
}

/// What the matrix's Python fake answers with.
pub fn matrix_reply(method: &str) -> String {
    format!("ret:{method}")
}

impl Fake {
    pub fn new(hits: Vec<Value>, reply: fn(&str) -> String) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            hits,
            reply,
            fail: false,
        }
    }

    pub fn pytest(hits: Vec<Value>) -> Self {
        Self::new(hits, words)
    }

    pub fn failing() -> Self {
        Self {
            fail: true,
            ..Self::new(Vec::new(), words)
        }
    }

    pub fn calls(&self) -> Vec<Value> {
        self.calls.lock().expect("not poisoned").clone()
    }

    fn log(&self, method: &str, call: Value) -> Result<String, BoxError> {
        self.calls.lock().expect("not poisoned").push(call);
        if self.fail {
            return Err(format!("the toolbox failed in {method}").into());
        }
        Ok((self.reply)(method))
    }
}

#[async_trait]
impl SocraToolbox for Fake {
    async fn switch_mode(&self, target: &str) -> Result<String, BoxError> {
        self.log("switch_mode", json!(["switch_mode", target]))
    }
    async fn record_exam_result(
        &self,
        question: &str,
        verdict: &str,
        note: &str,
        card: &str,
        attempt: Option<i64>,
    ) -> Result<String, BoxError> {
        self.log(
            "record_exam_result",
            json!(["record_exam_result", question, verdict, note, card, attempt]),
        )
    }
    async fn import_deck(&self, path: &str) -> Result<String, BoxError> {
        self.log("import_deck", json!(["import_deck", path]))
    }
    async fn start_deck(
        &self,
        deck: &str,
        subdeck: &str,
        mode: &str,
        new_limit: i64,
    ) -> Result<String, BoxError> {
        self.log(
            "start_deck",
            json!(["start_deck", deck, subdeck, mode, new_limit]),
        )
    }
    async fn next_card(&self, skip: bool, attempt: Option<i64>) -> Result<String, BoxError> {
        self.log("next_card", json!(["next_card", skip, attempt]))
    }
    async fn search_transcript(&self, query: &str, limit: i64) -> Result<Vec<Value>, BoxError> {
        self.log(
            "search_transcript",
            json!(["search_transcript", query, limit]),
        )?;
        Ok(self.hits.clone())
    }
    async fn present(&self, scene: &Value) -> Result<String, BoxError> {
        self.log("present", json!(["present", scene]))
    }
    async fn clear_scene(&self) -> Result<String, BoxError> {
        self.log("clear_scene", json!(["clear_scene"]))
    }
    async fn point_at(&self, targets: &Value) -> Result<String, BoxError> {
        self.log("point_at", json!(["point_at", targets]))
    }
    async fn show_result(&self, args: &Value) -> Result<String, BoxError> {
        self.log("show_result", json!(["show_result", args]))
    }
    async fn replay_step(&self, args: &Value) -> Result<String, BoxError> {
        self.log("replay_step", json!(["replay_step", args]))
    }
}

pub fn hit(turn: i64, role: &str, snippet: &str) -> Value {
    json!({"turn": turn, "role": role, "snippet": snippet})
}

/// Callbacks that log what they were given, like the closures of the Python test.
pub type Seen = Arc<Mutex<Vec<Value>>>;

pub fn logging<A, R>(
    seen: &Seen,
    describe: fn(A) -> Value,
    result: R,
) -> server_rs::socra_tools::Callback<A, R>
where
    A: Send + 'static,
    R: Clone + Send + Sync + 'static,
{
    let seen = seen.clone();
    callback(move |argument: A| {
        let seen = seen.clone();
        let result = result.clone();
        async move {
            seen.lock().expect("not poisoned").push(describe(argument));
            Ok::<R, BoxError>(result)
        }
    })
}
