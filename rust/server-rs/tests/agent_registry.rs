//! Tests for the agent backend registry, using an in-memory fake backend.
//! Port of `server/tests/test_agent_registry.py`; Rust-only tests are marked as such.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use futures::stream::{self, BoxStream};

use server_rs::agent_registry::{BackendRegistry, DuplicateBackendId, UnknownSelection};
use server_rs::domain::agent::*;
use server_rs::domain::modes::Mode;
use server_rs::ports::*;

struct FakeConversation;

#[async_trait::async_trait]
impl AgentConversation for FakeConversation {
    fn send(&self, text: &str) -> BoxStream<'_, AgentEvent> {
        let events: Vec<AgentEvent> = vec![ReplyDone::new(format!("echo: {text}")).into()];
        stream::iter(events).boxed()
    }
    async fn interrupt(&self) -> Result<(), BoxError> {
        Ok(())
    }
    async fn commands(&self) -> Result<Vec<CommandOption>, BoxError> {
        Ok(vec![])
    }
    async fn close(&self) -> Result<(), BoxError> {
        Ok(())
    }
}

/// What the fake's `check` does: return a status, or fail with this text (Python raised).
enum FakeStatus {
    Status(BackendStatus),
    Failure(String),
}

struct FakeBackend {
    id: String,
    label: String,
    supports_modes: bool,
    models: Vec<String>,
    status: FakeStatus,
    /// Rust-only: how long `check` takes (virtual time in the concurrency tests).
    check_delay: Duration,
}

impl FakeBackend {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_string(),
            // Python: `backend_id.title()`; ids in these tests are lowercase ASCII words.
            label: title_case(id),
            supports_modes: id == "alpha",
            models: vec!["small".to_string(), "large".to_string()],
            status: FakeStatus::Status(BackendStatus::new(BackendState::Ready)),
            check_delay: Duration::ZERO,
        }
    }

    fn with_models(mut self, models: &[&str]) -> Self {
        self.models = models.iter().map(|m| m.to_string()).collect();
        self
    }

    fn with_status(mut self, status: BackendStatus) -> Self {
        self.status = FakeStatus::Status(status);
        self
    }

    fn failing(mut self, message: &str) -> Self {
        self.status = FakeStatus::Failure(message.to_string());
        self
    }

    fn with_check_delay(mut self, delay: Duration) -> Self {
        self.check_delay = delay;
        self
    }

    fn shared(self) -> Arc<dyn AgentBackend> {
        Arc::new(self)
    }
}

fn title_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[async_trait::async_trait]
impl AgentBackend for FakeBackend {
    fn id(&self) -> &str {
        &self.id
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn supports_modes(&self) -> bool {
        self.supports_modes
    }
    fn models(&self) -> Vec<ModelOption> {
        self.models
            .iter()
            .map(|m| ModelOption::new(m.as_str(), title_case(m)))
            .collect()
    }
    async fn check(&self) -> Result<BackendStatus, BoxError> {
        if !self.check_delay.is_zero() {
            tokio::time::sleep(self.check_delay).await;
        }
        match &self.status {
            FakeStatus::Status(status) => Ok(status.clone()),
            FakeStatus::Failure(message) => Err(message.clone().into()),
        }
    }
    async fn open(
        &self,
        _model: &str,
        _cwd: &Path,
        _decide_permission: Arc<dyn PermissionDecider>,
        _mode: Option<&Mode>,
        _toolbox: Option<Arc<dyn SocraToolbox>>,
    ) -> Result<Box<dyn AgentConversation>, BoxError> {
        Ok(Box::new(FakeConversation))
    }
}

fn registry(backends: Vec<Arc<dyn AgentBackend>>) -> BackendRegistry {
    BackendRegistry::new(backends).expect("no duplicate ids")
}

// --- translated from pytest -----------------------------------------------------------------

#[test]
fn test_fake_backend_satisfies_port() {
    // Python: `isinstance(FakeBackend(), AgentBackend)` on a runtime-checkable Protocol. Here the
    // port is checked by the compiler: the fake coerces to a trait object.
    let _backend: Box<dyn AgentBackend> = Box::new(FakeBackend::new("fake"));
    let _shared: Arc<dyn AgentBackend> = FakeBackend::new("fake").shared();
}

#[tokio::test]
async fn test_describe_lists_backends_with_models_and_status() {
    let registry = registry(vec![
        FakeBackend::new("alpha")
            .with_models(&["a1", "a2"])
            .shared(),
        FakeBackend::new("beta")
            .with_models(&["b1"])
            .with_status(BackendStatus::with_message(
                BackendState::NotConfigured,
                "Missing login",
            ))
            .shared(),
    ]);

    let infos = registry.describe().await;

    assert_eq!(
        infos.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        ["alpha", "beta"]
    );
    assert_eq!(
        infos[0]
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["a1", "a2"]
    );
    assert_eq!(infos[0].status, BackendStatus::new(BackendState::Ready));
    assert_eq!(
        infos[1].status,
        BackendStatus::with_message(BackendState::NotConfigured, "Missing login")
    );
    assert_eq!(
        infos.iter().map(|i| i.supports_modes).collect::<Vec<_>>(),
        [true, false]
    );
}

#[tokio::test]
async fn test_describe_reports_failing_check_as_unreachable_without_hiding_others() {
    let registry = registry(vec![
        FakeBackend::new("broken").failing("CLI not found").shared(),
        FakeBackend::new("ok").shared(),
    ]);

    let infos = registry.describe().await;

    assert_eq!(infos[0].status.state, BackendState::Unreachable);
    assert!(infos[0].status.message.contains("CLI not found"));
    assert!(infos[1].status.ready());
}

#[test]
fn test_resolve_returns_backend_for_known_selection() {
    let beta = FakeBackend::new("beta").with_models(&["b1"]).shared();
    let registry = registry(vec![FakeBackend::new("alpha").shared(), Arc::clone(&beta)]);

    let resolved = registry
        .resolve(&AgentSelection::new("beta", "b1"))
        .unwrap();

    assert!(Arc::ptr_eq(&resolved, &beta));
}

#[test]
fn test_resolve_rejects_unknown_backend_or_model() {
    // Python parametrized over two selections.
    for selection in [
        AgentSelection::new("missing", "small"),
        AgentSelection::new("fake", "missing"),
    ] {
        let registry = registry(vec![FakeBackend::new("fake").shared()]);

        let result = registry.resolve(&selection);

        assert!(
            matches!(result, Err(UnknownSelection { .. })),
            "{selection:?}"
        );
    }
}

#[test]
fn test_duplicate_backend_ids_are_rejected() {
    let result = BackendRegistry::new(vec![
        FakeBackend::new("same").shared(),
        FakeBackend::new("same").shared(),
    ]);

    assert!(matches!(result, Err(DuplicateBackendId { .. })));
}

#[test]
fn test_default_selection_is_first_backend_first_model() {
    let registry = registry(vec![
        FakeBackend::new("alpha")
            .with_models(&["a1", "a2"])
            .shared(),
        FakeBackend::new("beta").shared(),
    ]);

    assert_eq!(
        registry.default_selection(),
        Some(AgentSelection::new("alpha", "a1"))
    );
    assert_eq!(
        BackendRegistry::new(vec![]).unwrap().default_selection(),
        None
    );
}

// --- Rust-only ------------------------------------------------------------------------------

/// Python `asyncio.gather` runs the checks together; here two 10 s checks take 10 s, not 20 s.
#[tokio::test(start_paused = true)]
async fn describe_runs_the_checks_concurrently() {
    let registry = registry(vec![
        FakeBackend::new("one")
            .with_check_delay(Duration::from_secs(10))
            .shared(),
        FakeBackend::new("two")
            .with_check_delay(Duration::from_secs(10))
            .shared(),
        FakeBackend::new("three")
            .with_check_delay(Duration::from_secs(10))
            .shared(),
    ]);
    let started = tokio::time::Instant::now();

    let infos = registry.describe().await;

    assert_eq!(started.elapsed(), Duration::from_secs(10));
    assert_eq!(infos.len(), 3);
}

/// A slow first backend finishing last must not reorder the result.
#[tokio::test(start_paused = true)]
async fn describe_keeps_registration_order_when_checks_finish_out_of_order() {
    let registry = registry(vec![
        FakeBackend::new("slow")
            .with_check_delay(Duration::from_secs(30))
            .with_status(BackendStatus::with_message(
                BackendState::NotConfigured,
                "slow",
            ))
            .shared(),
        FakeBackend::new("fast").failing("boom").shared(),
        FakeBackend::new("mid")
            .with_check_delay(Duration::from_secs(5))
            .shared(),
    ]);

    let infos = registry.describe().await;

    assert_eq!(
        infos.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        ["slow", "fast", "mid"]
    );
    assert_eq!(infos[0].status.message, "slow");
    assert_eq!(
        infos[1].status,
        BackendStatus::with_message(BackendState::Unreachable, "boom")
    );
    assert!(infos[2].status.ready());
}

#[tokio::test]
async fn describe_of_an_empty_registry_is_empty() {
    assert!(registry(vec![]).describe().await.is_empty());
}

#[tokio::test]
async fn a_failing_check_message_is_the_error_text_alone() {
    // Python: `BackendStatus("unreachable", str(exc))`.
    let registry = registry(vec![
        FakeBackend::new("broken").failing("CLI not found").shared(),
    ]);

    let infos = registry.describe().await;

    assert_eq!(
        infos[0].status,
        BackendStatus::with_message(BackendState::Unreachable, "CLI not found")
    );
}

#[test]
fn default_selection_is_none_when_no_backend_has_models() {
    let registry = registry(vec![
        FakeBackend::new("alpha").with_models(&[]).shared(),
        FakeBackend::new("beta").with_models(&[]).shared(),
    ]);

    assert_eq!(registry.default_selection(), None);
}

#[test]
fn default_selection_skips_backends_without_models() {
    let registry = registry(vec![
        FakeBackend::new("empty").with_models(&[]).shared(),
        FakeBackend::new("beta").with_models(&["b1", "b2"]).shared(),
    ]);

    assert_eq!(
        registry.default_selection(),
        Some(AgentSelection::new("beta", "b1"))
    );
}

#[test]
fn resolve_returns_the_backend_with_its_own_id_label_and_modes() {
    let registry = registry(vec![FakeBackend::new("alpha").shared()]);

    let backend = registry
        .resolve(&AgentSelection::new("alpha", "large"))
        .unwrap();

    assert_eq!(
        (backend.id(), backend.label(), backend.supports_modes()),
        ("alpha", "Alpha", true)
    );
}

#[test]
fn resolve_matches_model_ids_not_labels() {
    // Python calls `models()` on every `resolve` (no caching); a backend whose models change is
    // seen. Here the models are fixed, so this only pins that the model check uses ids, not labels.
    let registry = registry(vec![FakeBackend::new("alpha").shared()]);

    assert!(
        registry
            .resolve(&AgentSelection::new("alpha", "Small"))
            .is_err()
    );
    assert!(
        registry
            .resolve(&AgentSelection::new("alpha", "small"))
            .is_ok()
    );
}

#[test]
fn unknown_backend_message_matches_python() {
    let registry = registry(vec![FakeBackend::new("fake").shared()]);

    let error = registry
        .resolve(&AgentSelection::new("missing", "small"))
        .err()
        .unwrap();

    assert_eq!(error.to_string(), "Unknown agent backend: 'missing'");
}

#[test]
fn unknown_model_message_matches_python() {
    let registry = registry(vec![FakeBackend::new("fake").shared()]);

    let error = registry
        .resolve(&AgentSelection::new("fake", "missing"))
        .err()
        .unwrap();

    assert_eq!(
        error.to_string(),
        "Unknown model 'missing' for backend 'fake'"
    );
}

#[test]
fn duplicate_id_message_matches_python() {
    let error = BackendRegistry::new(vec![
        FakeBackend::new("same").shared(),
        FakeBackend::new("same").shared(),
    ])
    .err()
    .unwrap();

    assert_eq!(error.to_string(), "Duplicate agent backend id: 'same'");
    assert_eq!(error.id(), "same");
}

/// Expected texts were obtained by running Python 3 (`server/.venv`) on each id:
/// `f"Duplicate agent backend id: {x!r}"`, written here as Rust literals. Cases: quote choice,
/// backslash, `\n`/`\t`/`\r`, control and non-printable characters, printable non-ASCII kept.
#[test]
fn repr_quoting_matches_python() {
    let cases: [(&str, &str); 19] = [
        ("fake", "'fake'"),
        ("it's", "\"it's\""),
        ("say \"hi\"", "'say \"hi\"'"),
        ("both ' and \"", "'both \\' and \"'"),
        ("back\\slash", "'back\\\\slash'"),
        ("a\nb\tc\rd", "'a\\nb\\tc\\rd'"),
        ("\u{0}\u{7}\u{1b}\u{7f}", "'\\x00\\x07\\x1b\\x7f'"),
        ("\u{80}\u{9f}", "'\\x80\\x9f'"),
        ("caf\u{e9} \u{65e5}\u{672c}", "'caf\u{e9} \u{65e5}\u{672c}'"),
        ("\u{a0}nbsp", "'\\xa0nbsp'"),
        ("\u{200b}zw", "'\\u200bzw'"),
        ("\u{2028}", "'\\u2028'"),
        ("\u{e000}", "'\\ue000'"),
        ("emoji \u{1f600}", "'emoji \u{1f600}'"),
        ("", "''"),
        ("\u{ad}", "'\\xad'"),
        ("\u{890}", "'\\u0890'"),
        ("\u{13430}", "'\\U00013430'"),
        ("\u{2065}", "'\\u2065'"),
    ];
    for (id, repr) in cases {
        let error = BackendRegistry::new(vec![
            FakeBackend::new(id).shared(),
            FakeBackend::new(id).shared(),
        ])
        .err()
        .unwrap();
        assert_eq!(
            error.to_string(),
            format!("Duplicate agent backend id: {repr}"),
            "id {id:?}"
        );
    }
}

/// Same quoting through the two `UnknownSelection` messages (backend and model repr).
#[test]
fn repr_quoting_applies_to_both_names_in_the_unknown_model_message() {
    let registry = registry(vec![FakeBackend::new("it's").shared()]);

    let error = registry
        .resolve(&AgentSelection::new("it's", "a\"b'c"))
        .err()
        .unwrap();

    // Python: f"Unknown model {'a\"b\\'c'!r} for backend {\"it's\"!r}", computed by running it.
    assert_eq!(
        error.to_string(),
        "Unknown model 'a\"b\\'c' for backend \"it's\""
    );
}
