//! Translation of `server/tests/test_walkthrough_runner.py` (same test names, same assertions),
//! plus a few tests for what Rust adds (cancellation token, key order, drop guard).
//!
//! Scenes come from `tests/fixtures/walkthrough_scenes.json`, produced by the Python original
//! (`tests/fixtures/generate_walkthrough_scenes.py`).
//!
//! Event-loop order: Python's `Page.send` uses `call_soon`, so "playback done" runs after `send`
//! returns and the runner has started waiting. Here `Page::send` does `tokio::spawn`, which runs
//! when the runner first yields: the same order on the current-thread test runtime. `settle()` is
//! Python's `settle()`: `yield_now` stands for `sleep(0)`, then a 5 ms sleep (paused clock).

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use server_rs::domain::walkthrough::Command;
use server_rs::walkthrough::{COMPLETED_NOTE, RunError, Scene, WalkthroughIo, WalkthroughRunner};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use server_rs::ports::BoxError;

const CODE: &str = "a = 1\nb = 2\nc = a + b\nprint(c)";
const FIXTURE: &str = include_str!("fixtures/walkthrough_scenes.json");

// --- scenes ----------------------------------------------------------------------------------

struct FixtureScene {
    title: String,
    objects: Value,
    steps: Vec<(String, String)>,
    states: Vec<Value>,
}

impl Scene for FixtureScene {
    fn title(&self) -> &str {
        &self.title
    }
    fn objects_for_page(&self) -> Value {
        self.objects.clone()
    }
    fn step_count(&self) -> usize {
        self.steps.len()
    }
    fn step_id(&self, index: usize) -> &str {
        &self.steps[index].0
    }
    fn step_say(&self, index: usize) -> &str {
        &self.steps[index].1
    }
    fn state_at(&self, index: usize) -> Value {
        self.states[index].clone()
    }
}

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("the fixture is valid JSON")
}

fn scene_named(name: &str) -> Arc<dyn Scene> {
    let fixture = fixture();
    let raw = &fixture["scenes"][name];
    Arc::new(FixtureScene {
        title: raw["title"].as_str().unwrap().to_owned(),
        objects: raw["objects"].clone(),
        steps: raw["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                (
                    s["id"].as_str().unwrap().to_owned(),
                    s["say"].as_str().unwrap().to_owned(),
                )
            })
            .collect(),
        states: raw["states"].as_array().unwrap().clone(),
    })
}

fn make_walkthrough(count: usize) -> Arc<dyn Scene> {
    scene_named(&format!("steps_{count}"))
}

// --- the scripted page -----------------------------------------------------------------------

/// Records what the runner sends; plays each clip to the end unless held.
struct Page {
    messages: Mutex<Vec<Value>>,
    states: Mutex<Vec<String>>,
    connected: AtomicBool,
    hold: AtomicBool,
    runner: OnceLock<Arc<WalkthroughRunner>>,
    spoken: Mutex<Vec<String>>,
    /// Python tests swap `runner._synthesize`; here the page's synthesizer fails while this is set.
    synth_error: Mutex<Option<String>>,
    /// Makes sending an `ended` status fail (the error path of `_end`).
    fail_ended: AtomicBool,
    /// Fails `send` for an `ended` status with this reason.
    fail_reason: Mutex<Option<String>>,
    /// Fails `send` for messages of this type (the message is not recorded).
    fail_type: Mutex<Option<String>>,
    /// After recording an `ended` status with this reason, `send` sleeps 1 s: a cancel can land mid-await.
    slow_reason: Mutex<Option<String>>,
    /// Makes `wav_duration` fail.
    fail_duration: AtomicBool,
    /// Fails the next `set_state` with this state (after recording it), once.
    fail_state: Mutex<Option<String>>,
    /// Cancels this token inside the next `set_state` with this state, then fails it (Python's
    /// `task.cancel()` followed by a raise).
    cancel_in_state: Mutex<Option<(String, CancellationToken)>>,
    /// Makes the synthesizer panic.
    synth_panic: AtomicBool,
    /// Replaces the synthesized bytes.
    synth_bytes: Mutex<Option<Vec<u8>>>,
    /// Replaces the clip duration `wav_duration` reports (0.01 s otherwise).
    duration: Mutex<Option<f64>>,
}

#[async_trait]
impl WalkthroughIo for Page {
    fn synthesize(&self, text: &str) -> Result<Vec<u8>, BoxError> {
        if let Some(message) = self.synth_error.lock().unwrap().clone() {
            return Err(message.into());
        }
        if self.synth_panic.load(Ordering::SeqCst) {
            panic!("synth exploded");
        }
        self.spoken.lock().unwrap().push(text.to_owned());
        Ok(self
            .synth_bytes
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(wav_bytes))
    }

    fn wav_duration(&self, _wav: &[u8]) -> Result<f64, BoxError> {
        if self.fail_duration.load(Ordering::SeqCst) {
            return Err("duration failed".into());
        }
        Ok(self.duration.lock().unwrap().unwrap_or(0.01))
    }

    async fn send(&self, message: Value) -> Result<(), BoxError> {
        if self.fail_ended.load(Ordering::SeqCst) && message["status"] == "ended" {
            return Err("page send failed".into());
        }
        let ended_reason = (message["status"] == "ended")
            .then(|| message["reason"].as_str().unwrap_or_default().to_owned());
        if ended_reason.is_some() && ended_reason == *self.fail_reason.lock().unwrap() {
            return Err("page send failed".into());
        }
        let failing_type = self.fail_type.lock().unwrap().clone();
        if failing_type.is_some_and(|kind| message["type"] == kind.as_str()) {
            return Err("page send failed".into());
        }
        let slow = ended_reason.is_some() && ended_reason == *self.slow_reason.lock().unwrap();
        let done_seq = (message["type"] == "tts_audio" && !self.hold.load(Ordering::SeqCst))
            .then(|| message["step"]["seq"].as_u64().unwrap());
        self.messages.lock().unwrap().push(message);
        if let Some(seq) = done_seq {
            let runner = self.runner.get().expect("the runner is set").clone();
            tokio::spawn(async move { runner.handle_playback_done(seq) });
        }
        if slow {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        Ok(())
    }

    async fn set_state(&self, state: &str) -> Result<(), BoxError> {
        self.states.lock().unwrap().push(state.to_owned());
        let cancelling = {
            let mut slot = self.cancel_in_state.lock().unwrap();
            match slot.take() {
                Some((on, token)) if on == state => Some(token),
                other => {
                    *slot = other;
                    None
                }
            }
        };
        if let Some(token) = cancelling {
            token.cancel();
            return Err(format!("state {state} failed").into());
        }
        let mut failing = self.fail_state.lock().unwrap();
        if failing.as_deref() == Some(state) {
            *failing = None;
            return Err(format!("state {state} failed").into());
        }
        Ok(())
    }

    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }
}

impl Page {
    fn new() -> Arc<Self> {
        Arc::new(Page {
            messages: Mutex::new(Vec::new()),
            states: Mutex::new(Vec::new()),
            connected: AtomicBool::new(true),
            hold: AtomicBool::new(false),
            runner: OnceLock::new(),
            spoken: Mutex::new(Vec::new()),
            synth_error: Mutex::new(None),
            fail_ended: AtomicBool::new(false),
            fail_reason: Mutex::new(None),
            fail_type: Mutex::new(None),
            slow_reason: Mutex::new(None),
            fail_duration: AtomicBool::new(false),
            fail_state: Mutex::new(None),
            cancel_in_state: Mutex::new(None),
            synth_panic: AtomicBool::new(false),
            synth_bytes: Mutex::new(None),
            duration: Mutex::new(None),
        })
    }

    fn held() -> Arc<Self> {
        let page = Page::new();
        page.set_hold(true);
        page
    }

    fn set_hold(&self, hold: bool) {
        self.hold.store(hold, Ordering::SeqCst);
    }

    fn set_connected(&self, connected: bool) {
        self.connected.store(connected, Ordering::SeqCst);
    }

    fn messages(&self) -> Vec<Value> {
        self.messages.lock().unwrap().clone()
    }

    fn last_message(&self) -> Value {
        self.messages().pop().expect("the page got a message")
    }

    fn last_state(&self) -> String {
        self.states
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("the page got a state")
    }

    fn spoken(&self) -> Vec<String> {
        self.spoken.lock().unwrap().clone()
    }

    fn clips(&self) -> Vec<Value> {
        self.messages()
            .into_iter()
            .filter(|m| m["type"] == "tts_audio")
            .collect()
    }

    fn steps_heard(&self) -> Vec<u64> {
        self.clips()
            .iter()
            .map(|m| m["step"]["index"].as_u64().unwrap())
            .collect()
    }

    fn statuses(&self) -> Vec<String> {
        self.messages()
            .iter()
            .filter(|m| m["type"] == "walkthrough_status")
            .map(|m| m["status"].as_str().unwrap().to_owned())
            .collect()
    }
}

/// `tests.conftest.make_wav_bytes()`: a silent PCM-16 WAV (from the fixture).
fn wav_bytes() -> Vec<u8> {
    use base64::Engine as _;
    let fixture = fixture();
    base64::engine::general_purpose::STANDARD
        .decode(fixture["wav_base64"].as_str().unwrap())
        .unwrap()
}

fn make_runner(page: &Arc<Page>) -> Arc<WalkthroughRunner> {
    let runner = Arc::new(WalkthroughRunner::new(page.clone()));
    page.runner
        .set(runner.clone())
        .ok()
        .expect("the runner is set once");
    runner
}

async fn settle() {
    for _ in 0..6 {
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

type Task = JoinHandle<Result<Value, RunError>>;

fn spawn_run(runner: &Arc<WalkthroughRunner>, scene: Arc<dyn Scene>) -> Task {
    let runner = runner.clone();
    tokio::spawn(async move { runner.run(scene, &CancellationToken::new()).await })
}

fn spawn_replay(
    runner: &Arc<WalkthroughRunner>,
    scene: Arc<dyn Scene>,
    index: usize,
    say: Option<&str>,
    targets: Option<Vec<Value>>,
) -> Task {
    let runner = runner.clone();
    let say = say.map(str::to_owned);
    tokio::spawn(async move {
        runner
            .replay(scene, index, say, targets, &CancellationToken::new())
            .await
    })
}

/// `asyncio.wait_for(task, 2)`.
async fn finished(task: Task) -> Value {
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("the walkthrough ends within 2 s")
        .expect("the task did not panic")
        .expect("the walkthrough produced a result")
}

async fn run_now(runner: &WalkthroughRunner, scene: Arc<dyn Scene>) -> Value {
    runner
        .run(scene, &CancellationToken::new())
        .await
        .expect("a result")
}

/// `result | {"note": None}`.
fn without_note(mut result: Value) -> Value {
    result["note"] = Value::Null;
    result
}

fn pointing() -> Vec<Value> {
    vec![json!({"object": "src", "lines": [1, 1]})]
}

// --- tests -----------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn each_step_is_spoken_separately_with_its_focus_on_the_audio() {
    let page = Page::new();
    let runner = make_runner(&page);

    let result = run_now(&runner, make_walkthrough(3)).await;

    assert_eq!(
        without_note(result),
        json!({"status": "completed", "steps": 3, "note": null})
    );
    assert_eq!(page.spoken(), ["Step 1.", "Step 2.", "Step 3."]);
    assert_eq!(
        page.messages()[0],
        json!({
            "type": "walkthrough",
            "title": "",
            "objects": [{"id": "code", "primitive": "code", "params": {"code": CODE, "language": "python"}, "hidden": false}],
            "total": 3,
        })
    );
    let clips = page.clips();
    let lines: Vec<Value> = clips
        .iter()
        .map(|c| c["step"]["state"]["code"]["lines"].clone())
        .collect();
    assert_eq!(lines, [json!([1, 1]), json!([2, 2]), json!([3, 3])]);
    let ids: Vec<&str> = clips
        .iter()
        .map(|c| c["step"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["s1", "s2", "s3"]);
    let indexes: Vec<u64> = clips
        .iter()
        .map(|c| c["step"]["index"].as_u64().unwrap())
        .collect();
    assert_eq!(indexes, [1, 2, 3]);
    assert!(clips[0]["step"]["say"] == "Step 1." && clips[0]["step"]["total"] == 3);
    assert!(clips[0]["format"] == "wav" && !clips[0]["data"].as_str().unwrap().is_empty());
    let seqs: Vec<u64> = clips
        .iter()
        .map(|c| c["step"]["seq"].as_u64().unwrap())
        .collect();
    let distinct: HashSet<u64> = seqs.into_iter().collect();
    assert_eq!(distinct.len(), 3);
    assert_eq!(
        page.last_message(),
        json!({"type": "walkthrough_status", "status": "ended", "reason": "completed"})
    );
    assert!(page.states.lock().unwrap()[0] == "speaking" && page.last_state() == "idle");
    assert!(!runner.active());
}

#[tokio::test(start_paused = true)]
async fn a_step_without_focus_highlights_nothing() {
    let page = Page::new();
    let runner = make_runner(&page);
    run_now(&runner, scene_named("no_focus")).await;
    let clip = page.clips().remove(0);
    assert_eq!(
        clip["step"]["state"],
        json!({"code": {"visible": true, "lines": null}})
    );
}

#[tokio::test(start_paused = true)]
async fn pause_opens_listening_and_repeat_replays_the_same_step() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(2));
    settle().await;
    assert_eq!(page.steps_heard(), [1]);

    runner.command(Command::Pause);
    settle().await;
    assert!(runner.paused());
    assert!(page.statuses().last().unwrap() == "paused" && page.last_state() == "listening");

    page.set_hold(false);
    runner.command(Command::Repeat);
    let result = finished(task).await;

    assert_eq!(page.steps_heard(), [1, 1, 2]);
    assert_eq!(
        without_note(result),
        json!({"status": "completed", "steps": 2, "note": null})
    );
    assert!(page.statuses().contains(&"playing".to_owned()));
}

#[tokio::test(start_paused = true)]
async fn pause_before_playback_done_stays_on_the_step_that_was_playing() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(2));
    settle().await;
    assert_eq!(page.steps_heard(), [1]);
    let seq = page.clips()[0]["step"]["seq"].as_u64().unwrap();

    runner.command(Command::Pause);
    runner.handle_playback_done(seq);
    settle().await;

    assert!(runner.paused());
    assert!(page.statuses().last().unwrap() == "paused" && page.last_state() == "listening");
    assert_eq!(runner.snapshot()[1]["index"], 1);
    assert_eq!(page.steps_heard(), [1]);

    runner.command(Command::Stop);
    let result = finished(task).await;
    assert_eq!(result, json!({"status": "stopped", "step": 1, "total": 2}));
}

#[tokio::test(start_paused = true)]
async fn back_goes_to_the_previous_step_and_next_skips_one() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(3));
    settle().await;
    for command in [Command::Next, Command::Back, Command::Next, Command::Next] {
        runner.command(command);
        settle().await;
    }
    page.set_hold(false);
    runner.command(Command::Repeat);
    let result = finished(task).await;
    assert_eq!(page.steps_heard(), [1, 2, 1, 2, 3, 3]);
    assert_eq!(result["status"], "completed");
}

#[tokio::test(start_paused = true)]
async fn stop_ends_the_walkthrough_and_reports_where() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(3));
    settle().await;
    runner.command(Command::Next);
    settle().await;
    runner.command(Command::Stop);
    let result = finished(task).await;
    assert_eq!(result, json!({"status": "stopped", "step": 2, "total": 3}));
    assert_eq!(
        page.last_message(),
        json!({"type": "walkthrough_status", "status": "ended", "reason": "stopped"})
    );
    assert_eq!(page.last_state(), "idle");
}

#[tokio::test(start_paused = true)]
async fn playback_done_for_a_stopped_clip_cannot_finish_the_next_step() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(2));
    settle().await;
    let first_seq = page.messages()[2]["step"]["seq"].as_u64().unwrap();
    runner.command(Command::Next);
    settle().await;
    assert_eq!(page.steps_heard(), [1, 2]);

    runner.handle_playback_done(first_seq); // stale: the page stopped clip 1
    settle().await;
    assert!(!task.is_finished());

    runner.handle_playback_done(page.last_message()["step"]["seq"].as_u64().unwrap());
    assert_eq!(finished(task).await["status"], "completed");
}

#[tokio::test(start_paused = true)]
async fn a_second_walkthrough_is_refused_while_one_is_active() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(2));
    settle().await;
    assert_eq!(
        run_now(&runner, make_walkthrough(2)).await,
        json!({"status": "busy"})
    );
    runner.command(Command::Stop);
    finished(task).await;
}

#[tokio::test(start_paused = true)]
async fn losing_the_page_ends_the_walkthrough_even_while_paused() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(3));
    settle().await;
    runner.command(Command::Pause);
    settle().await;
    page.set_connected(false);
    runner.abort();
    let result = finished(task).await;
    assert_eq!(
        result,
        json!({"status": "page_disconnected", "step": 1, "total": 3})
    );
    assert!(!runner.active());
}

#[tokio::test(start_paused = true)]
async fn snapshot_lets_a_reconnected_page_catch_up() {
    let page = Page::held();
    let runner = make_runner(&page);
    assert_eq!(runner.snapshot(), Vec::<Value>::new());
    let task = spawn_run(&runner, make_walkthrough(2));
    settle().await;
    runner.command(Command::Pause);
    settle().await;
    let snapshot = runner.snapshot();
    let types: Vec<&str> = snapshot
        .iter()
        .map(|m| m["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        types,
        ["walkthrough", "walkthrough_step", "walkthrough_status"]
    );
    assert!(snapshot[1]["index"] == 1 && snapshot[1]["state"]["code"]["lines"] == json!([1, 1]));
    assert_eq!(snapshot[2]["status"], "paused");
    runner.command(Command::Stop);
    finished(task).await;
}

#[tokio::test(start_paused = true)]
async fn losing_the_page_still_ends_the_walkthrough_cleanly_for_a_returning_page() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(2));
    settle().await;
    page.set_connected(false);
    runner.abort();
    finished(task).await;
    assert_eq!(
        page.last_message(),
        json!({"type": "walkthrough_status", "status": "ended", "reason": "disconnected"})
    );
    assert_eq!(page.last_state(), "idle");
}

#[tokio::test(start_paused = true)]
async fn a_synthesis_failure_ends_the_walkthrough_and_reports_it() {
    let page = Page::new();
    let runner = make_runner(&page);
    *page.synth_error.lock().unwrap() = Some("voice model missing".into());

    let result = run_now(&runner, make_walkthrough(2)).await;

    assert!(result["status"] == "error" && result["step"] == 1);
    assert!(
        result["message"]
            .as_str()
            .unwrap()
            .contains("voice model missing")
    );
    assert_eq!(
        page.last_message(),
        json!({"type": "walkthrough_status", "status": "ended", "reason": "error"})
    );
    assert_eq!(page.last_state(), "idle");
    assert!(!runner.active());
}

#[tokio::test(start_paused = true)]
async fn a_completed_scene_tells_the_agent_it_is_over_and_still_on_screen() {
    let page = Page::new();
    let runner = make_runner(&page);

    let result = run_now(&runner, make_walkthrough(2)).await;

    assert!(result["status"] == "completed" && result["steps"] == 2);
    let note = result["note"].as_str().unwrap().to_lowercase();
    assert!(note.contains("finished"));
    assert!(note.contains("stays on screen until you call clear_scene"));
    assert!(note.contains("do not narrate"));
}

#[tokio::test(start_paused = true)]
async fn a_stopped_scene_carries_no_completed_note() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(3));
    settle().await;
    runner.command(Command::Stop);
    let result = finished(task).await;

    assert_eq!(result["status"], "stopped");
    assert!(result.get("note").is_none());
}

// --- a replay's say and pointing belong to that one clip (#71) -------------------------------

async fn spoken_after(page: &Arc<Page>, runner: &Arc<WalkthroughRunner>) -> Vec<Value> {
    page.spoken.lock().unwrap().clear();
    page.messages.lock().unwrap().clear();
    run_now(runner, make_walkthrough(2)).await;
    page.clips()
}

#[tokio::test(start_paused = true)]
async fn a_replay_without_say_speaks_the_steps_own_narration() {
    let page = Page::new();
    let runner = make_runner(&page);

    let result = finished(spawn_replay(&runner, make_walkthrough(2), 1, None, None)).await;

    assert_eq!(result["status"], "completed");
    assert_eq!(page.spoken(), ["Step 2."]);
    assert!(page.clips()[0]["step"].get("pointing").is_none());
}

#[tokio::test(start_paused = true)]
async fn a_replays_say_and_pointing_do_not_reach_a_later_scene_run() {
    let page = Page::new();
    let runner = make_runner(&page);

    finished(spawn_replay(
        &runner,
        make_walkthrough(2),
        0,
        Some("New words."),
        Some(pointing()),
    ))
    .await;
    let clips = spoken_after(&page, &runner).await;

    assert_eq!(page.spoken(), ["Step 1.", "Step 2."]);
    assert!(
        clips
            .iter()
            .all(|c| c["step"].get("pointing").is_none() && c["step"]["say"] != "New words.")
    );
}

#[tokio::test(start_paused = true)]
async fn a_replays_override_is_cleared_when_the_replay_is_stopped() {
    let page = Page::held();
    let runner = make_runner(&page);

    let task = spawn_replay(
        &runner,
        make_walkthrough(2),
        0,
        Some("New words."),
        Some(pointing()),
    );
    settle().await;
    runner.command(Command::Stop);
    assert_eq!(task.await.unwrap().unwrap()["status"], "stopped");
    page.set_hold(false);
    let clips = spoken_after(&page, &runner).await;

    assert_eq!(page.spoken(), ["Step 1.", "Step 2."]);
    assert!(clips.iter().all(|c| c["step"].get("pointing").is_none()));
}

#[tokio::test(start_paused = true)]
async fn a_replays_override_is_cleared_when_the_page_is_gone() {
    let page = Page::held();
    let runner = make_runner(&page);

    let task = spawn_replay(
        &runner,
        make_walkthrough(2),
        0,
        Some("New words."),
        Some(pointing()),
    );
    settle().await;
    runner.abort();
    assert_eq!(task.await.unwrap().unwrap()["status"], "page_disconnected");
    page.set_hold(false);
    let clips = spoken_after(&page, &runner).await;

    assert_eq!(page.spoken(), ["Step 1.", "Step 2."]);
    assert!(clips.iter().all(|c| c["step"].get("pointing").is_none()));
}

#[tokio::test(start_paused = true)]
async fn a_replays_override_is_cleared_when_the_replay_fails() {
    let page = Page::new();
    let runner = make_runner(&page);

    *page.synth_error.lock().unwrap() = Some("tts down".into());
    let result = finished(spawn_replay(
        &runner,
        make_walkthrough(2),
        0,
        Some("New words."),
        Some(pointing()),
    ))
    .await;
    *page.synth_error.lock().unwrap() = None;
    let clips = spoken_after(&page, &runner).await;

    assert_eq!(result["status"], "error");
    assert_eq!(page.spoken(), ["Step 1.", "Step 2."]);
    assert!(clips.iter().all(|c| c["step"].get("pointing").is_none()));
    assert_eq!(runner.snapshot(), Vec::<Value>::new());
}

// --- Rust-only: what the contract adds beyond the Python suite -------------------------------

#[tokio::test(start_paused = true)]
async fn results_and_clips_keep_pythons_key_order() {
    let page = Page::new();
    let runner = make_runner(&page);
    let result = run_now(&runner, make_walkthrough(1)).await;
    let keys = |value: &Value| {
        value
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>()
    };

    assert_eq!(keys(&result), ["status", "steps", "note"]);
    assert_eq!(result["note"], COMPLETED_NOTE);
    let clip = &page.clips()[0];
    assert_eq!(keys(clip), ["type", "format", "data", "step"]);
    // `say` keeps its place and `seq` is appended.
    assert_eq!(
        keys(&clip["step"]),
        ["index", "total", "id", "say", "state", "seq"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_replay_puts_pointing_last_on_the_step() {
    let page = Page::new();
    let runner = make_runner(&page);
    finished(spawn_replay(
        &runner,
        make_walkthrough(2),
        0,
        Some("New words."),
        Some(pointing()),
    ))
    .await;
    let step = page.clips()[0]["step"].clone();
    let keys: Vec<_> = step.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        keys,
        ["index", "total", "id", "say", "state", "seq", "pointing"]
    );
    assert_eq!(step["say"], "New words.");
    assert_eq!(step["pointing"], json!(pointing()));
}

#[tokio::test(start_paused = true)]
async fn a_failure_result_carries_the_step_total_and_message_in_order() {
    let page = Page::new();
    let runner = make_runner(&page);
    *page.synth_error.lock().unwrap() = Some("boom".into());
    let result = run_now(&runner, make_walkthrough(2)).await;
    assert_eq!(
        result.to_string(),
        r#"{"status":"error","step":1,"total":2,"message":"boom"}"#
    );
}

#[tokio::test(start_paused = true)]
async fn a_replay_outside_the_scene_is_an_error_result() {
    let page = Page::new();
    let runner = make_runner(&page);
    let result = finished(spawn_replay(&runner, make_walkthrough(2), 5, None, None)).await;
    assert_eq!(
        result,
        json!({"status": "error", "step": 6, "total": 2, "message": "tuple index out of range"})
    );
    assert_eq!(page.last_state(), "idle");
    assert!(!runner.active());
}

/// Python's int does not overflow, so `index + 1` is exact there; Rust reports the largest
/// `usize` instead of panicking or wrapping to 0.
#[tokio::test(start_paused = true)]
async fn a_replay_at_the_largest_index_is_an_error_result_without_overflow() {
    let page = Page::new();
    let runner = make_runner(&page);
    let task = spawn_replay(&runner, make_walkthrough(2), usize::MAX, None, None);
    let result = finished(task).await;
    assert_eq!(
        result,
        json!({"status": "error", "step": usize::MAX, "total": 2, "message": "tuple index out of range"})
    );
    assert_eq!(page.last_state(), "idle");
    assert!(!runner.active());
}

#[tokio::test(start_paused = true)]
async fn cancelling_closes_the_page_panel_and_resets_the_runner() {
    let page = Page::held();
    let runner = make_runner(&page);
    let token = CancellationToken::new();
    let task = {
        let (runner, token) = (runner.clone(), token.clone());
        tokio::spawn(async move { runner.run(make_walkthrough(2), &token).await })
    };
    settle().await;
    assert!(runner.active());

    token.cancel();
    let result = task.await.unwrap();

    assert!(matches!(result, Err(RunError::Cancelled)));
    assert_eq!(
        page.last_message(),
        json!({"type": "walkthrough_status", "status": "ended", "reason": "stopped"})
    );
    assert_eq!(page.last_state(), "idle");
    assert!(!runner.active() && !runner.paused());
    assert_eq!(runner.snapshot(), Vec::<Value>::new());
}

#[tokio::test(start_paused = true)]
async fn cancelling_while_paused_clears_the_paused_flag() {
    let page = Page::held();
    let runner = make_runner(&page);
    let token = CancellationToken::new();
    let task = {
        let (runner, token) = (runner.clone(), token.clone());
        tokio::spawn(async move { runner.run(make_walkthrough(2), &token).await })
    };
    settle().await;
    runner.command(Command::Pause);
    settle().await;
    assert!(runner.paused());

    token.cancel();
    assert!(matches!(task.await.unwrap(), Err(RunError::Cancelled)));
    assert!(!runner.paused());
}

#[tokio::test(start_paused = true)]
async fn a_dropped_future_resets_the_runner_without_messages() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(2));
    settle().await;
    let sent = page.messages().len();

    task.abort();
    settle().await;

    assert!(!runner.active());
    assert_eq!(page.messages().len(), sent);
    page.set_hold(false);
    assert_eq!(
        run_now(&runner, make_walkthrough(1)).await["status"],
        "completed"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failing_end_message_escapes_the_error_path() {
    let page = Page::new();
    let runner = make_runner(&page);
    *page.synth_error.lock().unwrap() = Some("boom".into());
    page.fail_ended.store(true, Ordering::SeqCst);

    let result = runner
        .run(make_walkthrough(2), &CancellationToken::new())
        .await;

    match result {
        Err(RunError::EndFailed(err)) => assert_eq!(err.to_string(), "page send failed"),
        other => panic!("expected EndFailed, got {other:?}"),
    }
    assert!(!runner.active());
}

#[tokio::test(start_paused = true)]
async fn commands_left_from_an_earlier_run_are_dropped() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(2));
    settle().await;
    runner.command(Command::Stop);
    runner.command(Command::Next); // queued behind the stop, never read
    assert_eq!(finished(task).await["status"], "stopped");

    page.set_hold(false);
    let result = run_now(&runner, make_walkthrough(2)).await;
    assert_eq!(result["status"], "completed");
    assert_eq!(page.steps_heard(), [1, 1, 2]);
}

#[tokio::test(start_paused = true)]
async fn a_clip_that_never_reports_done_ends_after_the_grace_period() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(1));
    settle().await;
    assert!(!task.is_finished());

    tokio::time::sleep(Duration::from_secs(3)).await;
    let result = finished(task).await;
    assert_eq!(result["status"], "completed");
}

/// Python's `asyncio.wait` never times out with `timeout=nan` or `timeout=inf` (checked on
/// CPython 3.14), so a clip with a non-finite duration waits for the page's playback done.
#[tokio::test(start_paused = true)]
async fn a_non_finite_duration_waits_for_the_page_like_python() {
    for duration in [f64::NAN, f64::INFINITY] {
        let page = Page::held();
        *page.duration.lock().unwrap() = Some(duration);
        let runner = make_runner(&page);
        let task = spawn_run(&runner, make_walkthrough(1));
        settle().await;
        tokio::time::sleep(Duration::from_secs(100_000)).await;
        assert!(!task.is_finished(), "a {duration} duration timed out");

        let seq = page.clips()[0]["step"]["seq"].as_u64().unwrap();
        runner.handle_playback_done(seq);
        assert_eq!(finished(task).await["status"], "completed", "{duration}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_timed_out_clip_ends_the_walkthrough_when_the_page_is_gone() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(2));
    settle().await;
    page.set_connected(false);

    tokio::time::sleep(Duration::from_secs(3)).await;
    let result = finished(task).await;
    assert_eq!(
        result,
        json!({"status": "page_disconnected", "step": 1, "total": 2})
    );
}

// --- cancellation edges (Python: a task cancelled before it starts runs no body) ---------------

fn spawn_run_with(
    runner: &Arc<WalkthroughRunner>,
    scene: Arc<dyn Scene>,
    token: &CancellationToken,
) -> Task {
    let (runner, token) = (runner.clone(), token.clone());
    tokio::spawn(async move { runner.run(scene, &token).await })
}

fn spawn_replay_with(
    runner: &Arc<WalkthroughRunner>,
    scene: Arc<dyn Scene>,
    index: usize,
    token: &CancellationToken,
) -> Task {
    let (runner, token) = (runner.clone(), token.clone());
    tokio::spawn(async move { runner.replay(scene, index, None, None, &token).await })
}

fn ended_reasons(page: &Page) -> Vec<String> {
    page.messages()
        .iter()
        .filter(|m| m["status"] == "ended")
        .map(|m| m["reason"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_token_cancelled_before_the_run_starts_runs_nothing() {
    let page = Page::new();
    let runner = make_runner(&page);
    let token = CancellationToken::new();
    token.cancel();

    let run = runner.run(make_walkthrough(2), &token).await;
    let replay = runner
        .replay(make_walkthrough(2), 0, None, None, &token)
        .await;

    assert!(matches!(run, Err(RunError::Cancelled)));
    assert!(matches!(replay, Err(RunError::Cancelled)));
    assert!(page.messages().is_empty() && page.states.lock().unwrap().is_empty());
    assert!(!runner.active() && !runner.paused());
    assert_eq!(
        run_now(&runner, make_walkthrough(1)).await["status"],
        "completed"
    );
}

#[tokio::test(start_paused = true)]
async fn cancelling_while_the_error_is_being_closed_is_a_cancellation() {
    for replay in [false, true] {
        let page = Page::new();
        let runner = make_runner(&page);
        *page.synth_error.lock().unwrap() = Some("boom".into());
        *page.slow_reason.lock().unwrap() = Some("error".into());
        let token = CancellationToken::new();
        let task = if replay {
            spawn_replay_with(&runner, make_walkthrough(2), 0, &token)
        } else {
            spawn_run_with(&runner, make_walkthrough(2), &token)
        };
        settle().await;
        assert_eq!(ended_reasons(&page), ["error"]);

        token.cancel();

        assert!(matches!(task.await.unwrap(), Err(RunError::Cancelled)));
        // Python: the cancellation escapes the `except Exception` block; no `stopped` follows.
        assert_eq!(ended_reasons(&page), ["error"]);
        assert!(!runner.active() && !runner.paused());
    }
}

#[tokio::test(start_paused = true)]
async fn cancelling_while_the_completed_end_is_sent_ends_completed_then_stopped() {
    let page = Page::new();
    let runner = make_runner(&page);
    *page.slow_reason.lock().unwrap() = Some("completed".into());
    let token = CancellationToken::new();
    let task = spawn_run_with(&runner, make_walkthrough(1), &token);
    settle().await;
    assert_eq!(ended_reasons(&page), ["completed"]);

    token.cancel();

    assert!(matches!(task.await.unwrap(), Err(RunError::Cancelled)));
    assert_eq!(ended_reasons(&page), ["completed", "stopped"]);
    assert_eq!(page.last_state(), "idle");
    assert!(!runner.active());
}

#[tokio::test(start_paused = true)]
async fn a_failing_stop_message_on_the_cancel_path_is_end_failed_and_resets_the_runner() {
    let page = Page::held();
    let runner = make_runner(&page);
    *page.fail_reason.lock().unwrap() = Some("stopped".into());
    let token = CancellationToken::new();
    let task = spawn_run_with(&runner, make_walkthrough(2), &token);
    settle().await;
    runner.command(Command::Pause);
    settle().await;
    assert!(runner.paused());

    token.cancel();

    match task.await.unwrap() {
        Err(RunError::EndFailed(err)) => assert_eq!(err.to_string(), "page send failed"),
        other => panic!("expected EndFailed, got {other:?}"),
    }
    assert!(!runner.active() && !runner.paused());
    assert_eq!(runner.snapshot(), Vec::<Value>::new());
}

// --- failures end in an `error` result like Python's `except Exception` -----------------------

fn error_result(step: usize, total: usize, message: &str) -> Value {
    json!({"status": "error", "step": step, "total": total, "message": message})
}

fn assert_closed_with_error(page: &Page, runner: &WalkthroughRunner) {
    assert_eq!(
        page.last_message(),
        json!({"type": "walkthrough_status", "status": "ended", "reason": "error"})
    );
    assert_eq!(page.last_state(), "idle");
    assert!(!runner.active() && !runner.paused());
}

#[tokio::test(start_paused = true)]
async fn a_failing_audio_send_is_an_error_result() {
    let page = Page::new();
    let runner = make_runner(&page);
    *page.fail_type.lock().unwrap() = Some("tts_audio".into());

    let result = run_now(&runner, make_walkthrough(2)).await;

    assert_eq!(result, error_result(1, 2, "page send failed"));
    assert!(page.clips().is_empty());
    assert_eq!(page.statuses(), ["playing", "ended"]);
    assert_closed_with_error(&page, &runner);
}

#[tokio::test(start_paused = true)]
async fn a_failing_wav_duration_is_an_error_result_after_the_clip_was_sent() {
    let page = Page::new();
    let runner = make_runner(&page);
    page.fail_duration.store(true, Ordering::SeqCst);

    let result = run_now(&runner, make_walkthrough(2)).await;

    assert_eq!(result, error_result(1, 2, "duration failed"));
    assert_eq!(page.clips().len(), 1);
    assert_closed_with_error(&page, &runner);
}

#[tokio::test(start_paused = true)]
async fn a_failing_speaking_state_is_an_error_result_before_any_clip() {
    let page = Page::new();
    let runner = make_runner(&page);
    *page.fail_state.lock().unwrap() = Some("speaking".into());

    let result = run_now(&runner, make_walkthrough(2)).await;

    assert_eq!(result, error_result(1, 2, "state speaking failed"));
    assert!(page.clips().is_empty() && page.spoken().is_empty());
    assert_eq!(*page.states.lock().unwrap(), ["speaking", "idle"]);
    assert_closed_with_error(&page, &runner);
}

#[tokio::test(start_paused = true)]
async fn a_failing_idle_state_after_ended_is_an_error_result_with_a_second_ended() {
    let page = Page::new();
    let runner = make_runner(&page);
    *page.fail_state.lock().unwrap() = Some("idle".into());

    let result = run_now(&runner, make_walkthrough(2)).await;

    assert_eq!(result, error_result(2, 2, "state idle failed"));
    assert_eq!(ended_reasons(&page), ["completed", "error"]);
    assert_eq!(
        *page.states.lock().unwrap(),
        ["speaking", "speaking", "idle", "idle"]
    );
    assert_closed_with_error(&page, &runner);
}

#[tokio::test(start_paused = true)]
async fn a_panicking_synthesizer_is_an_error_result() {
    let page = Page::new();
    let runner = make_runner(&page);
    page.synth_panic.store(true, Ordering::SeqCst);

    let result = run_now(&runner, make_walkthrough(2)).await;

    assert!(result["status"] == "error" && result["step"] == 1 && result["total"] == 2);
    assert!(result["message"].as_str().unwrap().contains("panicked"));
    assert_closed_with_error(&page, &runner);
}

#[tokio::test(start_paused = true)]
async fn a_failing_listening_state_when_a_pause_starts_is_an_error_result() {
    let page = Page::held();
    let runner = make_runner(&page);
    *page.fail_state.lock().unwrap() = Some("listening".into());
    let task = spawn_run(&runner, make_walkthrough(2));
    settle().await;

    runner.command(Command::Pause);
    let result = finished(task).await;

    assert_eq!(result, error_result(1, 2, "state listening failed"));
    assert_eq!(page.statuses(), ["playing", "paused", "ended"]);
    assert_eq!(
        *page.states.lock().unwrap(),
        ["speaking", "listening", "idle"]
    );
    assert_closed_with_error(&page, &runner);
    assert_eq!(runner.snapshot(), Vec::<Value>::new());
}

// --- clips: encoding and overrides --------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn the_audio_travels_as_standard_padded_base64() {
    use base64::Engine as _;
    // Encodes to "++++/////w==": `+`, `/` and padding, which URL_SAFE or NO_PAD would change.
    let bytes = vec![0xfb, 0xef, 0xbe, 0xff, 0xff, 0xff, 0xff];
    let page = Page::new();
    *page.synth_bytes.lock().unwrap() = Some(bytes.clone());
    let runner = make_runner(&page);

    run_now(&runner, make_walkthrough(1)).await;

    let data = page.clips()[0]["data"].as_str().unwrap().to_owned();
    assert_eq!(data, "++++/////w==");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&data)
        .unwrap();
    assert_eq!(decoded, bytes);
}

#[tokio::test(start_paused = true)]
async fn an_empty_say_speaks_the_narration_and_empty_targets_point_at_nothing() {
    let page = Page::new();
    let runner = make_runner(&page);

    let result = finished(spawn_replay(
        &runner,
        make_walkthrough(2),
        0,
        Some(""),
        Some(vec![]),
    ))
    .await;

    assert_eq!(result["status"], "completed");
    assert_eq!(page.spoken(), ["Step 1."]);
    let step = &page.clips()[0]["step"];
    assert_eq!(step["say"], "Step 1.");
    assert!(step.get("pointing").is_none());
}

// --- commands and endings the Python suite does not pin -----------------------------------------

#[tokio::test(start_paused = true)]
async fn resume_and_repeat_while_playing_replay_the_step_without_pausing() {
    for command in [Command::Resume, Command::Repeat] {
        let page = Page::held();
        let runner = make_runner(&page);
        let task = spawn_run(&runner, make_walkthrough(2));
        settle().await;

        runner.command(command);
        settle().await;

        assert_eq!(page.steps_heard(), [1, 1]);
        assert!(!runner.paused());
        assert_eq!(page.statuses(), ["playing"]);
        runner.command(Command::Stop);
        assert_eq!(
            finished(task).await,
            json!({"status": "stopped", "step": 1, "total": 2})
        );
    }
}

#[tokio::test(start_paused = true)]
async fn next_on_the_last_step_completes_the_scene() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(1));
    settle().await;

    runner.command(Command::Next);
    let result = finished(task).await;

    assert_eq!(
        without_note(result),
        json!({"status": "completed", "steps": 1, "note": null})
    );
    assert_eq!(ended_reasons(&page), ["completed"]);
}

#[tokio::test(start_paused = true)]
async fn a_clip_that_finishes_while_the_page_is_gone_ends_page_disconnected() {
    let page = Page::new();
    page.set_connected(false);
    let runner = make_runner(&page);

    let result = run_now(&runner, make_walkthrough(2)).await;

    assert_eq!(
        result,
        json!({"status": "page_disconnected", "step": 1, "total": 2})
    );
    assert_eq!(ended_reasons(&page), ["disconnected"]);
}

struct EmptyScene;

impl Scene for EmptyScene {
    fn title(&self) -> &str {
        ""
    }
    fn objects_for_page(&self) -> Value {
        json!([])
    }
    fn step_count(&self) -> usize {
        0
    }
    fn step_id(&self, _index: usize) -> &str {
        unreachable!("no steps")
    }
    fn step_say(&self, _index: usize) -> &str {
        unreachable!("no steps")
    }
    fn state_at(&self, _index: usize) -> Value {
        unreachable!("no steps")
    }
}

#[tokio::test(start_paused = true)]
async fn an_empty_scene_is_an_error_result_like_pythons_index_error() {
    let page = Page::new();
    let runner = make_runner(&page);

    let result = run_now(&runner, Arc::new(EmptyScene)).await;

    assert_eq!(result, error_result(1, 0, "tuple index out of range"));
    let types: Vec<String> = page
        .messages()
        .iter()
        .map(|m| m["type"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        types,
        ["walkthrough", "walkthrough_status", "walkthrough_status"]
    );
    assert_eq!(*page.states.lock().unwrap(), ["idle"]);
    assert_closed_with_error(&page, &runner);
}

#[tokio::test(start_paused = true)]
async fn a_replay_is_refused_while_a_run_is_active() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = spawn_run(&runner, make_walkthrough(2));
    settle().await;

    let replay = runner
        .replay(
            make_walkthrough(2),
            0,
            None,
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(replay, json!({"status": "busy"}));
    assert_eq!(page.steps_heard(), [1]);
    runner.command(Command::Stop);
    finished(task).await;
}

async fn held_replay(page: &Arc<Page>, runner: &Arc<WalkthroughRunner>) -> Task {
    let task = spawn_replay(runner, make_walkthrough(3), 1, None, None);
    settle().await;
    assert_eq!(page.steps_heard(), [2]);
    task
}

#[tokio::test(start_paused = true)]
async fn a_replay_paused_then_resumed_or_repeated_plays_the_step_again() {
    for command in [Command::Resume, Command::Repeat] {
        let page = Page::held();
        let runner = make_runner(&page);
        let task = held_replay(&page, &runner).await;
        runner.command(Command::Pause);
        settle().await;
        assert!(runner.paused());

        page.set_hold(false);
        runner.command(command);
        let result = finished(task).await;

        assert_eq!(
            result,
            json!({"status": "completed", "step": 2, "total": 3})
        );
        assert_eq!(page.steps_heard(), [2, 2]);
        assert_eq!(page.statuses(), ["paused", "playing", "ended"]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_replay_paused_then_stopped_ends_stopped_on_its_step() {
    let page = Page::held();
    let runner = make_runner(&page);
    let task = held_replay(&page, &runner).await;
    runner.command(Command::Pause);
    settle().await;

    runner.command(Command::Stop);

    assert_eq!(
        finished(task).await,
        json!({"status": "stopped", "step": 2, "total": 3})
    );
    assert_eq!(page.statuses(), ["paused", "ended"]);
    assert_eq!(page.steps_heard(), [2]);
}

#[tokio::test(start_paused = true)]
async fn back_or_next_during_a_replay_ends_it_stopped_on_its_step() {
    for command in [Command::Back, Command::Next] {
        let page = Page::held();
        let runner = make_runner(&page);
        let task = held_replay(&page, &runner).await;

        runner.command(command);

        assert_eq!(
            finished(task).await,
            json!({"status": "stopped", "step": 2, "total": 3})
        );
        assert_eq!(ended_reasons(&page), ["stopped"]);
        assert_eq!(page.steps_heard(), [2]);
    }
}

// --- a cancel that is already pending when the `error` close starts ---------------------------

#[tokio::test(start_paused = true)]
async fn a_cancel_pending_when_the_error_close_starts_still_sends_it_like_python() {
    let page = Page::new();
    let runner = make_runner(&page);
    let token = CancellationToken::new();
    *page.cancel_in_state.lock().unwrap() = Some(("speaking".into(), token.clone()));

    let result = spawn_run_with(&runner, make_walkthrough(2), &token)
        .await
        .unwrap();

    // Python: the page gets `ended/error` and `idle`, and awaiting the task raises CancelledError.
    assert!(matches!(result, Err(RunError::Cancelled)), "{result:?}");
    assert_eq!(ended_reasons(&page), ["error"]);
    assert_eq!(*page.states.lock().unwrap(), ["speaking", "idle"]);
    assert!(!runner.active());
}

#[tokio::test(start_paused = true)]
async fn a_cancel_pending_while_the_error_close_suspends_interrupts_it_like_python() {
    let page = Page::new();
    let runner = make_runner(&page);
    let token = CancellationToken::new();
    *page.cancel_in_state.lock().unwrap() = Some(("speaking".into(), token.clone()));
    *page.slow_reason.lock().unwrap() = Some("error".into());

    let result = spawn_run_with(&runner, make_walkthrough(2), &token)
        .await
        .unwrap();

    // Python: `ended/error` is sent, the sleep inside `send` is cancelled, `idle` is never set.
    assert!(matches!(result, Err(RunError::Cancelled)), "{result:?}");
    assert_eq!(ended_reasons(&page), ["error"]);
    assert_eq!(*page.states.lock().unwrap(), ["speaking"]);
    assert!(!runner.active());
}
