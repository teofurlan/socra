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
}

#[async_trait]
impl WalkthroughIo for Page {
    fn synthesize(&self, text: &str) -> Result<Vec<u8>, BoxError> {
        if let Some(message) = self.synth_error.lock().unwrap().clone() {
            return Err(message.into());
        }
        self.spoken.lock().unwrap().push(text.to_owned());
        Ok(wav_bytes())
    }

    fn wav_duration(&self, _wav: &[u8]) -> Result<f64, BoxError> {
        Ok(0.01)
    }

    async fn send(&self, message: Value) -> Result<(), BoxError> {
        if self.fail_ended.load(Ordering::SeqCst) && message["status"] == "ended" {
            return Err("page send failed".into());
        }
        let done_seq = (message["type"] == "tts_audio" && !self.hold.load(Ordering::SeqCst))
            .then(|| message["step"]["seq"].as_u64().unwrap());
        self.messages.lock().unwrap().push(message);
        if let Some(seq) = done_seq {
            let runner = self.runner.get().expect("the runner is set").clone();
            tokio::spawn(async move { runner.handle_playback_done(seq) });
        }
        Ok(())
    }

    async fn set_state(&self, state: &str) -> Result<(), BoxError> {
        self.states.lock().unwrap().push(state.to_owned());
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
    let mut seqs: Vec<u64> = clips
        .iter()
        .map(|c| c["step"]["seq"].as_u64().unwrap())
        .collect();
    seqs.dedup();
    assert_eq!(seqs.len(), 3);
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
