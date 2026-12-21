//! Tests for `ports` and the agent/mode domain types. No pytest test covers these types on their
//! own (the Python suite exercises them through the code that uses them), so the tests below pin
//! the Python definitions: dataclass defaults, `BackendStatus.ready`, and the Protocol shapes.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeZone, Utc};
use futures::StreamExt;
use futures::stream::{self, BoxStream};
use serde_json::{Map, Value, json};

use server_rs::domain::agent::*;
use server_rs::domain::modes::{Mode, ModeId};
use server_rs::ports::*;

// --- fakes ----------------------------------------------------------------------------------

struct FakeSynthesizer;
impl SpeechSynthesizer for FakeSynthesizer {
    fn synthesize(&self, text: &str) -> Result<Vec<u8>, BoxError> {
        Ok(text.as_bytes().to_vec())
    }
}

struct FakeRecognizer;
impl SpeechRecognizer for FakeRecognizer {
    fn transcribe(&self, wav_bytes: &[u8], prompt: &str) -> Result<String, BoxError> {
        if wav_bytes.is_empty() {
            return Err("no audio".into());
        }
        Ok(format!("{prompt}{}", wav_bytes.len()))
    }
}

struct FakeConversation {
    interrupted: Arc<Mutex<bool>>,
}
#[async_trait::async_trait]
impl AgentConversation for FakeConversation {
    fn send(&self, text: &str) -> BoxStream<'_, AgentEvent> {
        let events: Vec<AgentEvent> =
            vec![TextDelta::new(text).into(), ReplyDone::new(text).into()];
        stream::iter(events).boxed()
    }
    async fn interrupt(&self) -> Result<(), BoxError> {
        *self.interrupted.lock().unwrap() = true;
        Ok(())
    }
    async fn commands(&self) -> Result<Vec<CommandOption>, BoxError> {
        Ok(vec![CommandOption::new("help")])
    }
    async fn close(&self) -> Result<(), BoxError> {
        Ok(())
    }
}

struct FakeToolbox;
#[async_trait::async_trait]
impl SocraToolbox for FakeToolbox {
    async fn switch_mode(&self, target: &str) -> Result<String, BoxError> {
        Ok(format!("switch {target}"))
    }
    async fn record_exam_result(
        &self,
        question: &str,
        _verdict: &str,
        _note: &str,
        _card: &str,
        _attempt: Option<i64>,
    ) -> Result<String, BoxError> {
        Ok(question.to_string())
    }
    async fn import_deck(&self, path: &str) -> Result<String, BoxError> {
        Ok(path.to_string())
    }
    async fn start_deck(
        &self,
        deck: &str,
        _s: &str,
        mode: &str,
        n: i64,
    ) -> Result<String, BoxError> {
        Ok(format!("{deck} {mode} {n}"))
    }
    async fn next_card(&self, skip: bool, _attempt: Option<i64>) -> Result<String, BoxError> {
        Ok(skip.to_string())
    }
    async fn search_transcript(&self, query: &str, _limit: i64) -> Result<Vec<Value>, BoxError> {
        Ok(vec![json!({"turn": 1, "role": "user", "snippet": query})])
    }
    async fn present(&self, _scene: &Value) -> Result<String, BoxError> {
        Ok("completed".into())
    }
    async fn clear_scene(&self) -> Result<String, BoxError> {
        Ok("cleared".into())
    }
    async fn point_at(&self, _targets: &Value) -> Result<String, BoxError> {
        Ok("pointed".into())
    }
    async fn show_result(&self, _args: &Value) -> Result<String, BoxError> {
        Ok("shown".into())
    }
    async fn replay_step(&self, _args: &Value) -> Result<String, BoxError> {
        Ok("replayed".into())
    }
}

#[derive(Default)]
struct FakeBackend {
    /// Shared with each conversation it opens, so a test can see that `interrupt` was reached.
    interrupted: Arc<Mutex<bool>>,
}
#[async_trait::async_trait]
impl AgentBackend for FakeBackend {
    fn id(&self) -> &str {
        "fake"
    }
    fn label(&self) -> &str {
        "Fake"
    }
    fn supports_modes(&self) -> bool {
        true
    }
    fn models(&self) -> Vec<ModelOption> {
        vec![ModelOption::new("m1", "Model 1")]
    }
    async fn check(&self) -> Result<BackendStatus, BoxError> {
        Ok(BackendStatus::new(BackendState::Ready))
    }
    async fn open(
        &self,
        _model: &str,
        cwd: &Path,
        decide_permission: Arc<dyn PermissionDecider>,
        _mode: Option<&Mode>,
        _toolbox: Option<Arc<dyn SocraToolbox>>,
    ) -> Result<Box<dyn AgentConversation>, BoxError> {
        if !decide_permission
            .decide(PermissionRequest::new("r", "Read", "Read"))
            .await
        {
            return Err(format!("denied in {}", cwd.display()).into());
        }
        Ok(Box::new(FakeConversation {
            interrupted: self.interrupted.clone(),
        }))
    }
}

struct FakeScheduler;
impl ReviewScheduler for FakeScheduler {
    fn review(
        &self,
        schedule: Option<&Map<String, Value>>,
        verdict: &str,
        _now: DateTime<Utc>,
    ) -> Result<Map<String, Value>, BoxError> {
        if verdict == "bogus" {
            return Err("Unknown verdict".into());
        }
        Ok(schedule.cloned().unwrap_or_default())
    }
    fn due_or_none(&self, schedule: Option<&Map<String, Value>>) -> Option<DateTime<Utc>> {
        schedule.map(|_| Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap())
    }
}

// --- object safety ----------------------------------------------------------------------------

#[test]
fn speech_ports_work_through_trait_objects() {
    let synthesizer: Box<dyn SpeechSynthesizer> = Box::new(FakeSynthesizer);
    assert_eq!(synthesizer.synthesize("hi").unwrap(), b"hi");
    let recognizer: Arc<dyn SpeechRecognizer> = Arc::new(FakeRecognizer);
    assert_eq!(recognizer.transcribe(&[0, 1], "p").unwrap(), "p2");
    assert!(recognizer.transcribe(&[], "").is_err());
}

#[tokio::test]
async fn a_backend_opens_a_conversation_through_trait_objects() {
    let interrupted = Arc::new(Mutex::new(false));
    let backend: Box<dyn AgentBackend> = Box::new(FakeBackend {
        interrupted: interrupted.clone(),
    });
    assert_eq!(
        (backend.id(), backend.label(), backend.supports_modes()),
        ("fake", "Fake", true)
    );
    assert_eq!(backend.models(), vec![ModelOption::new("m1", "Model 1")]);
    assert!(backend.check().await.unwrap().ready());

    let allow: Arc<dyn PermissionDecider> = Arc::new(|_request: PermissionRequest| async { true });
    let toolbox: Arc<dyn SocraToolbox> = Arc::new(FakeToolbox);
    let conversation = backend
        .open("m1", &PathBuf::from("/work"), allow, None, Some(toolbox))
        .await
        .unwrap();

    let events: Vec<AgentEvent> = conversation.send("hello").collect().await;
    assert_eq!(
        events,
        vec![
            TextDelta::new("hello").into(),
            ReplyDone::new("hello").into()
        ]
    );
    assert!(!*interrupted.lock().unwrap());
    conversation.interrupt().await.unwrap();
    assert!(*interrupted.lock().unwrap());
    assert_eq!(
        conversation.commands().await.unwrap(),
        vec![CommandOption::new("help")]
    );
    conversation.close().await.unwrap();
}

#[tokio::test]
async fn a_closure_is_a_permission_decider() {
    let deny: Box<dyn PermissionDecider> = Box::new(|_request: PermissionRequest| async { false });
    assert!(
        !deny
            .decide(PermissionRequest::new("1", "Bash", "Run"))
            .await
    );

    let only_reads: Arc<dyn PermissionDecider> =
        Arc::new(|request: PermissionRequest| async move { request.tool == "Read" });
    assert!(
        only_reads
            .decide(PermissionRequest::new("1", "Read", "Read"))
            .await
    );
    assert!(
        !only_reads
            .decide(PermissionRequest::new("2", "Bash", "Run"))
            .await
    );

    let backend = FakeBackend::default();
    let refused = backend
        .open("m1", Path::new("/w"), deny.into(), None, None)
        .await;
    assert!(refused.is_err());
}

#[tokio::test]
async fn a_toolbox_is_used_through_an_arc() {
    let toolbox: Arc<dyn SocraToolbox> = Arc::new(FakeToolbox);
    assert_eq!(toolbox.switch_mode("exam").await.unwrap(), "switch exam");
    assert_eq!(
        toolbox
            .record_exam_result("q", "pass", "n", "", None)
            .await
            .unwrap(),
        "q"
    );
    assert_eq!(toolbox.import_deck("a.apkg").await.unwrap(), "a.apkg");
    assert_eq!(
        toolbox.start_deck("d", "", "review", 20).await.unwrap(),
        "d review 20"
    );
    assert_eq!(toolbox.next_card(false, None).await.unwrap(), "false");
    assert_eq!(toolbox.search_transcript("x", 5).await.unwrap().len(), 1);
    assert_eq!(toolbox.present(&json!({})).await.unwrap(), "completed");
    assert_eq!(toolbox.clear_scene().await.unwrap(), "cleared");
    assert_eq!(toolbox.point_at(&json!([])).await.unwrap(), "pointed");
    assert_eq!(toolbox.show_result(&json!({})).await.unwrap(), "shown");
    assert_eq!(toolbox.replay_step(&json!({})).await.unwrap(), "replayed");
}

#[test]
fn a_scheduler_is_used_through_a_box() {
    let scheduler: Box<dyn ReviewScheduler> = Box::new(FakeScheduler);
    let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    assert!(scheduler.review(None, "good", now).unwrap().is_empty());
    assert!(scheduler.review(None, "bogus", now).is_err());
    assert_eq!(scheduler.due_or_none(None), None);
    assert!(scheduler.due_or_none(Some(&Map::new())).is_some());
}

// --- domain types ---------------------------------------------------------------------------------

#[test]
fn backend_status_ready_is_true_only_for_the_ready_state() {
    assert!(BackendStatus::new(BackendState::Ready).ready());
    assert!(!BackendStatus::with_message(BackendState::NotConfigured, "Missing login").ready());
    assert!(!BackendStatus::with_message(BackendState::Unreachable, "Offline").ready());
}

#[test]
fn dataclass_defaults_match_python() {
    assert_eq!(BackendStatus::new(BackendState::Ready).message, "");
    let command = CommandOption::new("review");
    assert_eq!(
        (command.description.as_str(), command.hint.as_str()),
        ("", "")
    );
    let info = BackendInfo::new("b", "B", vec![], BackendStatus::new(BackendState::Ready));
    assert!(!info.supports_modes);
    assert_eq!(PermissionRequest::new("1", "Bash", "Run").detail, "");
    assert!(!TextDelta::new("x").spoken);
    let activity = ToolActivity::new("Read");
    assert_eq!(
        (activity.summary.as_str(), activity.path.as_str()),
        ("", "")
    );
    let mode = Mode::new(ModeId::Mentor, "Mentor", "text", ["present"], "go");
    assert_eq!(mode.after_pending, "");
    assert_eq!(mode.tools.len(), 1);
    assert_eq!(
        [ModeId::Agent, ModeId::Mentor, ModeId::Exam].map(ModeId::as_str),
        ["agent", "mentor", "exam"]
    );
    // `AgentSelection`, `ModelOption`, `TextChunk` and `ReplyDone` have no defaults in
    // `domain/agent.py`: every field is required, so there is nothing to pin.
}

#[test]
fn events_compare_by_value_and_convert_into_the_union() {
    assert_eq!(
        AgentEvent::from(AgentError::new("x")),
        AgentEvent::AgentError(AgentError::new("x"))
    );
    assert_ne!(
        AgentEvent::from(TextChunk::new("x")),
        AgentEvent::from(TextDelta::new("x"))
    );
    // The selector compares statuses like the registry test: BackendStatus("ready") == ...
    assert_eq!(
        BackendStatus::new(BackendState::Ready),
        BackendStatus::with_message(BackendState::Ready, "")
    );
    assert_eq!(
        AgentSelection::new("claude", "opus"),
        AgentSelection::new("claude", "opus")
    );
}
