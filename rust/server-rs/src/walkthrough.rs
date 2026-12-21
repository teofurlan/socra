//! Port of `server/src/socra_server/walkthrough.py`: plays a narrated scene, one clip per step,
//! the step's visual state sent with its audio.
//!
//! The runner is independent of MCP and of the page transport: it is given a [`WalkthroughIo`]
//! (synthesizer, page sender, turn state) so any entrypoint can drive it.
//!
//! Results and page messages stay JSON with Python's keys, values and key order, because the
//! results go to the agent as tool results. Differences from Python are listed in the
//! "Differences from Python" section of `rust/server-rs/README.md` and marked `Rust:` below.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{error, warn};

use crate::domain::walkthrough::{Command, Outcome, StepCursor};
use crate::ports::BoxError;

/// Seconds added to a clip's duration before giving up on the page's "playback done".
pub const PLAYBACK_GRACE_S: f64 = 2.0;

/// Said to the agent in the tool result: the page keeps the last step up after the scene ends.
pub const COMPLETED_NOTE: &str = "The scene has finished playing. Its last step stays on screen until you call clear_scene. \
Do not narrate the scene as if it were appearing now (never say it is on screen now); \
it was already narrated step by step. You may briefly ask a follow-up question.";

/// What the runner reads from a scene (`socra_server.domain.scene.Scene`, which stays in Python).
///
/// Step indexes are 0-based; the runner only asks for indexes below [`Scene::step_count`].
pub trait Scene: Send + Sync {
    fn title(&self) -> &str;
    /// What the page needs to draw each object (`Scene.objects_for_page()`).
    fn objects_for_page(&self) -> Value;
    fn step_count(&self) -> usize;
    fn step_id(&self, index: usize) -> &str;
    fn step_say(&self, index: usize) -> &str;
    /// Every object's state while the step is speaking (`Scene.state_at()`).
    fn state_at(&self, index: usize) -> Value;
}

/// The five callables `WalkthroughRunner` is given in Python, as one trait.
///
/// One trait instead of five `Arc<dyn Fn>`: a fake page implements one `impl` block and keeps its
/// recorded state in `self`, instead of cloning an `Arc` into each closure and boxing each future.
#[async_trait]
pub trait WalkthroughIo: Send + Sync {
    /// Text to WAV bytes. Runs on a blocking thread (`asyncio.to_thread` in Python).
    fn synthesize(&self, text: &str) -> Result<Vec<u8>, BoxError>;
    /// Seconds of audio in a WAV.
    fn wav_duration(&self, wav: &[u8]) -> Result<f64, BoxError>;
    /// Send a message to the page.
    async fn send(&self, message: Value) -> Result<(), BoxError>;
    /// Set the turn state (`speaking`, `listening`, `idle`).
    async fn set_state(&self, state: &str) -> Result<(), BoxError>;
    /// Rust: infallible (Python's callable could raise; it is a flag lookup in every caller).
    fn is_connected(&self) -> bool;
}

/// Why `run` or `replay` returned no result.
#[derive(Debug)]
pub enum RunError {
    /// The token was cancelled. Unless it was cancelled before the call (then nothing ran) or while
    /// the `error` close was being sent (as in Python, no `stopped` follows), the runner sent
    /// `ended`/`stopped` first.
    Cancelled,
    /// Closing the walkthrough (`ended` message or `idle` state) failed on the error or cancel
    /// path. Python lets that exception escape `run`; this carries it.
    EndFailed(BoxError),
    /// Internal: a step failed; turned into an `error` result and never returned.
    Failed(BoxError),
    /// Internal: the cursor is outside the scene (Python's `IndexError`); same handling as `Failed`.
    IndexOutOfRange,
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunError::Cancelled => f.write_str("walkthrough cancelled"),
            RunError::EndFailed(err) | RunError::Failed(err) => err.fmt(f),
            // Python's text for an out-of-range tuple index; it goes into the `error` result.
            RunError::IndexOutOfRange => f.write_str("tuple index out of range"),
        }
    }
}

impl std::error::Error for RunError {}

impl From<BoxError> for RunError {
    fn from(err: BoxError) -> Self {
        RunError::Failed(err)
    }
}

enum Msg {
    Command(Command),
    /// Python's `_GONE`: the page is gone.
    Gone,
}

/// What ended a step: it played to the end, a command cut it short, or the page is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    Done,
    Command(Command),
    Gone,
}

impl From<Msg> for Event {
    fn from(msg: Msg) -> Self {
        match msg {
            Msg::Command(command) => Event::Command(command),
            Msg::Gone => Event::Gone,
        }
    }
}

#[derive(Default)]
struct State {
    active: bool,
    paused: bool,
    scene: Option<Arc<dyn Scene>>,
    cursor: Option<StepCursor>,
    say_override: Option<String>,
    pointing_override: Option<Vec<Value>>,
    commands: Option<mpsc::UnboundedSender<Msg>>,
    seq: u64,
}

/// Per-run receiving ends: a fresh command queue and a view of the page's playback-done signal.
struct Channels {
    commands: mpsc::UnboundedReceiver<Msg>,
    done: watch::Receiver<u64>,
}

pub struct WalkthroughRunner {
    io: Arc<dyn WalkthroughIo>,
    state: Mutex<State>,
    /// The last clip `seq` the page reported done. Level-triggered: a value left from an earlier
    /// clip never equals the next clip's `seq`, so it cannot finish it.
    done: watch::Sender<u64>,
}

/// Resets the run state when `run`/`replay` ends for any reason, including a dropped future.
///
/// Rust: `Drop` cannot await, so a dropped future sends no `ended` message and sets no `idle`
/// state; only cancellation through the token does. Python's `finally` has the same limit.
struct ActiveGuard<'a>(&'a Mutex<State>);

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        let mut state = lock(self.0);
        state.active = false;
        state.paused = false;
        state.scene = None;
        state.cursor = None;
        state.say_override = None;
        state.pointing_override = None;
        state.commands = None;
    }
}

/// Clears `paused` when the wait for a command ends or is dropped (Python's inner `finally`).
struct PausedGuard<'a>(&'a Mutex<State>);

impl Drop for PausedGuard<'_> {
    fn drop(&mut self) {
        lock(self.0).paused = false;
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl WalkthroughRunner {
    pub fn new(io: Arc<dyn WalkthroughIo>) -> Self {
        Self {
            io,
            state: Mutex::new(State::default()),
            done: watch::channel(0).0,
        }
    }

    // ------------------------------------------------------------------ //
    // Page-facing surface                                                  //
    // ------------------------------------------------------------------ //

    pub fn active(&self) -> bool {
        lock(&self.state).active
    }

    pub fn paused(&self) -> bool {
        lock(&self.state).paused
    }

    /// A user command (button, voice or typed); ignored when nothing is playing.
    pub fn command(&self, command: Command) {
        self.enqueue(Msg::Command(command));
    }

    /// The page is gone: end the walkthrough instead of waiting for it.
    pub fn abort(&self) {
        self.enqueue(Msg::Gone);
    }

    fn enqueue(&self, msg: Msg) {
        let state = lock(&self.state);
        if state.active
            && let Some(commands) = &state.commands
        {
            // The receiver lives as long as the run, which is as long as `active`.
            let _ = commands.send(msg);
        }
    }

    /// The page finished (or stopped) a clip; only the current clip counts.
    pub fn handle_playback_done(&self, seq: u64) {
        // Publish while holding the lock: two calls cannot interleave their read of `seq` and
        // their publish, so an older value never overwrites a newer one.
        let state = lock(&self.state);
        if seq == state.seq {
            self.done.send_replace(seq);
        }
    }

    /// Messages that bring a newly connected page up to the current step.
    pub fn snapshot(&self) -> Vec<Value> {
        let (scene, index, paused) = {
            let state = lock(&self.state);
            match (state.active, &state.scene, &state.cursor) {
                (true, Some(scene), Some(cursor)) => (scene.clone(), cursor.index, state.paused),
                _ => return Vec::new(),
            }
        };
        // Rust: Python raises `IndexError` for a cursor outside the scene; here there is nothing to show.
        if index >= scene.step_count() {
            return Vec::new();
        }
        let mut step = step_info(scene.as_ref(), index);
        step.insert("type".into(), json!("walkthrough_step"));
        vec![
            walkthrough_message(scene.as_ref()),
            Value::Object(step),
            json!({"type": "walkthrough_status", "status": if paused { "paused" } else { "playing" }}),
        ]
    }

    // ------------------------------------------------------------------ //
    // Playback                                                             //
    // ------------------------------------------------------------------ //

    /// Marks the runner active and returns the run's channels, or `None` when one is already active.
    fn begin(
        &self,
        scene: &Arc<dyn Scene>,
        cursor: StepCursor,
        say: Option<String>,
        pointing: Option<Vec<Value>>,
    ) -> Option<Channels> {
        let mut state = lock(&self.state);
        if state.active {
            return None;
        }
        // A fresh queue per run: a command left from an earlier run is dropped with the old one.
        let (tx, rx) = mpsc::unbounded_channel();
        state.say_override = say;
        state.pointing_override = pointing;
        state.active = true;
        state.paused = false;
        state.scene = Some(scene.clone());
        state.cursor = Some(cursor);
        state.commands = Some(tx);
        Some(Channels {
            commands: rx,
            done: self.done.subscribe(),
        })
    }

    fn cursor_index(&self) -> usize {
        lock(&self.state)
            .cursor
            .as_ref()
            .map_or(0, |cursor| cursor.index)
    }

    fn move_cursor(&self, move_with: impl FnOnce(&mut StepCursor) -> Outcome) -> Outcome {
        let mut state = lock(&self.state);
        // `run` and `replay` hold the guard that keeps the cursor set while they use it.
        let cursor = state
            .cursor
            .as_mut()
            .expect("the cursor is set while a run is active");
        move_with(cursor)
    }

    /// Play every step; return how it ended.
    ///
    /// Cancelling `cancel` ends the walkthrough like the caller cancelling the task in Python: the
    /// page gets `ended`/`stopped`, then this returns [`RunError::Cancelled`]. A token that is
    /// already cancelled runs nothing (a Python task cancelled before it starts runs no body):
    /// no message, no state change, [`RunError::Cancelled`].
    ///
    /// Callers must cancel through the token, not by aborting the task: a dropped future sends no
    /// `ended` message and sets no `idle` state (the runner is still reset). Aborting is the
    /// second-level escape that a second `cancel()` is in Python. When closing the page fails on
    /// the cancel path, [`RunError::EndFailed`] comes back instead of [`RunError::Cancelled`], as
    /// the failure escapes in Python. A cancel that lands while a failure is being closed (the
    /// `error` close) still yields [`RunError::Cancelled`] instead of the `error` result, with the
    /// close sent as far as it runs without suspending.
    pub async fn run(
        &self,
        scene: Arc<dyn Scene>,
        cancel: &CancellationToken,
    ) -> Result<Value, RunError> {
        if cancel.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        let total = scene.step_count();
        let Some(mut channels) = self.begin(&scene, StepCursor::new(total), None, None) else {
            return Ok(json!({"status": "busy"}));
        };
        let _guard = ActiveGuard(&self.state);
        let body = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(RunError::Cancelled),
            result = self.run_steps(&scene, total, &mut channels) => result,
        };
        match body {
            Err(RunError::Cancelled) => self.close_cancelled().await,
            Err(err) => {
                let at = self.cursor_index() + 1;
                self.close_failed(err, at, total, "Walkthrough failed", cancel)
                    .await
            }
            ok => ok,
        }
    }

    async fn run_steps(
        &self,
        scene: &Arc<dyn Scene>,
        total: usize,
        channels: &mut Channels,
    ) -> Result<Value, RunError> {
        self.io.send(walkthrough_message(scene.as_ref())).await?;
        self.io
            .send(json!({"type": "walkthrough_status", "status": "playing"}))
            .await?;
        loop {
            let mut event = self.play_current(channels).await?;
            if event == Event::Command(Command::Pause) {
                event = self.wait_while_paused(channels).await?;
            }
            let outcome = match event {
                Event::Gone => {
                    self.end("disconnected").await?;
                    return Ok(
                        json!({"status": "page_disconnected", "step": self.cursor_index() + 1, "total": total}),
                    );
                }
                Event::Done => self.move_cursor(StepCursor::advance),
                Event::Command(command) => self.move_cursor(|cursor| cursor.apply(command)),
            };
            if outcome == Outcome::Play {
                continue;
            }
            let at = self.cursor_index() + 1;
            self.end(if outcome == Outcome::Finished {
                "completed"
            } else {
                "stopped"
            })
            .await?;
            if outcome == Outcome::Finished {
                return Ok(json!({"status": "completed", "steps": total, "note": COMPLETED_NOTE}));
            }
            return Ok(json!({"status": "stopped", "step": at, "total": total}));
        }
    }

    /// Play one step of a scene that already ended again, then end on it; the page keeps the scene.
    ///
    /// `say` is spoken instead of the step's own narration (and is what the page shows as said);
    /// `targets` (already validated) travel on the step's own `tts_audio` as `pointing`, so the
    /// page highlights them while the new explanation is spoken.
    ///
    /// Cancellation, a token cancelled before the call, aborting and [`RunError::EndFailed`] behave
    /// as in [`WalkthroughRunner::run`]: cancel through the token, not by aborting the task.
    /// Rust: `index` is unsigned; the caller must validate it (Python also accepts a negative
    /// index, which wraps).
    pub async fn replay(
        &self,
        scene: Arc<dyn Scene>,
        index: usize,
        say: Option<String>,
        targets: Option<Vec<Value>>,
        cancel: &CancellationToken,
    ) -> Result<Value, RunError> {
        if cancel.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        let total = scene.step_count();
        let pointing = targets.filter(|targets| !targets.is_empty());
        let Some(mut channels) =
            self.begin(&scene, StepCursor::with_index(total, index), say, pointing)
        else {
            return Ok(json!({"status": "busy"}));
        };
        let _guard = ActiveGuard(&self.state);
        let body = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(RunError::Cancelled),
            result = self.replay_step(index, total, &mut channels) => result,
        };
        match body {
            Err(RunError::Cancelled) => self.close_cancelled().await,
            Err(err) => {
                // Saturating: Python's int cannot overflow; `usize::MAX` reports itself.
                self.close_failed(err, index.saturating_add(1), total, "Replay failed", cancel)
                    .await
            }
            ok => ok,
        }
    }

    async fn replay_step(
        &self,
        index: usize,
        total: usize,
        channels: &mut Channels,
    ) -> Result<Value, RunError> {
        let mut event = self.play_current(channels).await?;
        while event != Event::Done {
            if event == Event::Command(Command::Pause) {
                event = self.wait_while_paused(channels).await?;
            }
            match event {
                Event::Gone => {
                    self.end("disconnected").await?;
                    return Ok(
                        json!({"status": "page_disconnected", "step": index + 1, "total": total}),
                    );
                }
                Event::Command(Command::Repeat | Command::Resume) => {
                    event = self.play_current(channels).await?
                }
                Event::Done => {}
                Event::Command(_) => {
                    self.end("stopped").await?;
                    return Ok(json!({"status": "stopped", "step": index + 1, "total": total}));
                }
            }
        }
        self.end("completed").await?;
        Ok(json!({"status": "completed", "step": index + 1, "total": total}))
    }

    /// The caller gave up on the scene: close the page's panel, then report the cancellation.
    async fn close_cancelled(&self) -> Result<Value, RunError> {
        self.end("stopped").await.map_err(RunError::EndFailed)?;
        Err(RunError::Cancelled)
    }

    /// A step failed: log it, close the panel and return the `error` result.
    ///
    /// The close is polled before the token is checked, like Python, where `_end("error")` runs
    /// until its first real suspension even when `_must_cancel` is already set. A cancel that is
    /// already pending therefore still lets `end` send what it can without suspending; if `end`
    /// suspends, the cancel interrupts it (no further messages), and if it completes, the
    /// cancellation still wins. Either way the caller gets [`RunError::Cancelled`] and no
    /// `stopped` message: in Python the `CancelledError` arrives inside the `except Exception`
    /// block, which the sibling `except CancelledError` does not see.
    async fn close_failed(
        &self,
        err: RunError,
        at: usize,
        total: usize,
        what: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, RunError> {
        error!(error = %err, "{what} at step {at}");
        tokio::select! {
            biased;
            ended = self.end("error") => ended.map_err(RunError::EndFailed)?,
            () = cancel.cancelled() => return Err(RunError::Cancelled),
        }
        if cancel.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        Ok(json!({"status": "error", "step": at, "total": total, "message": err.to_string()}))
    }

    async fn end(&self, reason: &str) -> Result<(), BoxError> {
        self.io
            .send(json!({"type": "walkthrough_status", "status": "ended", "reason": reason}))
            .await?;
        self.io.set_state("idle").await
    }

    /// Speak the current step. Returns `Done` or the event that cut it short.
    async fn play_current(&self, channels: &mut Channels) -> Result<Event, RunError> {
        let (scene, index, say_override, pointing) = {
            let state = lock(&self.state);
            let scene = state.scene.clone().ok_or(RunError::IndexOutOfRange)?;
            let index = state.cursor.as_ref().map_or(0, |cursor| cursor.index);
            (
                scene,
                index,
                state.say_override.clone(),
                state.pointing_override.clone(),
            )
        };
        if index >= scene.step_count() {
            return Err(RunError::IndexOutOfRange);
        }
        self.io.set_state("speaking").await?;
        // `or` in Python: an empty override falls back to the step's narration.
        let say = say_override
            .filter(|say| !say.is_empty())
            .unwrap_or_else(|| scene.step_say(index).to_owned());
        let wav = {
            let io = self.io.clone();
            let text = say.clone();
            tokio::task::spawn_blocking(move || io.synthesize(&text))
                .await
                .map_err(|err| RunError::Failed(Box::new(err)))??
        };
        // The user acted while this step was being prepared.
        if let Ok(msg) = channels.commands.try_recv() {
            return Ok(msg.into());
        }
        let seq = {
            let mut state = lock(&self.state);
            state.seq += 1;
            state.seq
        };
        let mut info = step_info(scene.as_ref(), index);
        info.insert("say".into(), json!(say)); // replaces `say` in place
        info.insert("seq".into(), json!(seq)); // appended
        if let Some(pointing) = pointing.filter(|pointing| !pointing.is_empty()) {
            info.insert("pointing".into(), Value::Array(pointing));
        }
        self.io
            .send(json!({
                "type": "tts_audio",
                "format": "wav",
                "data": STANDARD.encode(&wav),
                "step": info,
            }))
            .await?;

        let timeout_s = self.io.wav_duration(&wav)? + PLAYBACK_GRACE_S;
        // Python's `asyncio.wait` never times out on NaN or +inf and at once on a negative timeout.
        let timeout = if timeout_s.is_nan() {
            Duration::MAX
        } else {
            Duration::try_from_secs_f64(timeout_s.max(0.0)).unwrap_or(Duration::MAX)
        };
        let waited = tokio::time::timeout(timeout, async {
            // The command branch is first: a command beats a clip that also finished.
            tokio::select! {
                biased;
                msg = channels.commands.recv() => Some(msg.map_or(Event::Gone, Event::from)),
                _ = channels.done.wait_for(|done| *done == seq) => None,
            }
        })
        .await;
        match waited {
            Ok(Some(event)) => return Ok(event),
            Ok(None) => {}
            Err(_) => warn!(
                "Walkthrough step {} playback wait timed out after {:.2} s",
                index + 1,
                timeout_s
            ),
        }
        Ok(if self.io.is_connected() {
            Event::Done
        } else {
            Event::Gone
        })
    }

    /// Listen for a command; returns it (never `pause`) or the loss of the page.
    async fn wait_while_paused(&self, channels: &mut Channels) -> Result<Event, RunError> {
        lock(&self.state).paused = true;
        self.io
            .send(json!({"type": "walkthrough_status", "status": "paused"}))
            .await?;
        self.io.set_state("listening").await?;
        let event = {
            let _paused = PausedGuard(&self.state);
            loop {
                let event = channels
                    .commands
                    .recv()
                    .await
                    .map_or(Event::Gone, Event::from);
                if event != Event::Command(Command::Pause) {
                    break event;
                }
            }
        };
        if event != Event::Gone && event != Event::Command(Command::Stop) {
            self.io
                .send(json!({"type": "walkthrough_status", "status": "playing"}))
                .await?;
        }
        Ok(event)
    }
}

fn walkthrough_message(scene: &dyn Scene) -> Value {
    json!({
        "type": "walkthrough",
        "title": scene.title(),
        "objects": scene.objects_for_page(),
        "total": scene.step_count(),
    })
}

fn step_info(scene: &dyn Scene, index: usize) -> Map<String, Value> {
    let mut info = Map::new();
    info.insert("index".into(), json!(index + 1));
    info.insert("total".into(), json!(scene.step_count()));
    info.insert("id".into(), json!(scene.step_id(index)));
    info.insert("say".into(), json!(scene.step_say(index)));
    info.insert("state".into(), scene.state_at(index));
    info
}
