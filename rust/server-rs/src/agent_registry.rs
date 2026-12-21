//! Port of `server/src/socra_server/agent_registry.py`: the registry of agent backends, what the
//! selector shows and what a selection means.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use futures::future::join_all;

use crate::domain::agent::{AgentSelection, BackendInfo, BackendState, BackendStatus};
use crate::ports::AgentBackend;
use crate::pyfmt::py_str_repr;

/// The selection names a backend or model this server does not offer.
///
/// Rust: an error value, returned by `resolve`; Python raised `ValueError`.
///
/// The `Display` text equals Python's `str(exc)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownSelection {
    message: String,
}

impl fmt::Display for UnknownSelection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UnknownSelection {}

/// Two backends were registered under the same id (Python raised a bare `ValueError`).
///
/// Rust: an error value, returned by `BackendRegistry::new`.
///
/// The `Display` text equals Python's `str(exc)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateBackendId {
    id: String,
}

impl DuplicateBackendId {
    /// The id that was registered twice.
    pub fn id(&self) -> &str {
        &self.id
    }
}

impl fmt::Display for DuplicateBackendId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Duplicate agent backend id: {}", py_str_repr(&self.id))
    }
}

impl std::error::Error for DuplicateBackendId {}

pub struct BackendRegistry {
    // Rust: Python used an insertion-ordered dict; a Vec keeps the registration order and the map
    // finds a backend by id.
    backends: Vec<Arc<dyn AgentBackend>>,
    index: HashMap<String, usize>,
}

impl BackendRegistry {
    /// Rust: Python's `__init__` raised `ValueError` on a duplicate id; here it is an `Err`.
    pub fn new(
        backends: impl IntoIterator<Item = Arc<dyn AgentBackend>>,
    ) -> Result<Self, DuplicateBackendId> {
        let mut registered: Vec<Arc<dyn AgentBackend>> = Vec::new();
        let mut index = HashMap::new();
        for backend in backends {
            if index.contains_key(backend.id()) {
                return Err(DuplicateBackendId {
                    id: backend.id().to_string(),
                });
            }
            index.insert(backend.id().to_string(), registered.len());
            registered.push(backend);
        }
        Ok(Self {
            backends: registered,
            index,
        })
    }

    /// List every backend with its models and current status, in registration order.
    ///
    /// Rust: the checks run concurrently with `join_all`, which replaces `asyncio.gather`.
    pub async fn describe(&self) -> Vec<BackendInfo> {
        let statuses = join_all(self.backends.iter().map(|b| Self::status(b.as_ref()))).await;
        self.backends
            .iter()
            .zip(statuses)
            .map(|(b, status)| BackendInfo {
                id: b.id().to_string(),
                label: b.label().to_string(),
                models: b.models(),
                status,
                supports_modes: b.supports_modes(),
            })
            .collect()
    }

    /// Rust: returns a shared handle (`Arc`) where Python returned the backend object itself.
    pub fn resolve(
        &self,
        selection: &AgentSelection,
    ) -> Result<Arc<dyn AgentBackend>, UnknownSelection> {
        let Some(&position) = self.index.get(&selection.backend) else {
            return Err(UnknownSelection {
                message: format!("Unknown agent backend: {}", py_str_repr(&selection.backend)),
            });
        };
        let backend = &self.backends[position];
        if !backend.models().iter().any(|m| m.id == selection.model) {
            return Err(UnknownSelection {
                message: format!(
                    "Unknown model {} for backend {}",
                    py_str_repr(&selection.model),
                    py_str_repr(&selection.backend)
                ),
            });
        }
        Ok(Arc::clone(backend))
    }

    /// The first model of the first backend that has any; `None` when no backend has models.
    pub fn default_selection(&self) -> Option<AgentSelection> {
        self.backends.iter().find_map(|backend| {
            backend
                .models()
                .first()
                .map(|model| AgentSelection::new(backend.id(), model.id.as_str()))
        })
    }

    async fn status(backend: &dyn AgentBackend) -> BackendStatus {
        // A failing check must not hide the other backends from the selector.
        // Rust: an `Err` stands for the exception Python's `except Exception` caught; a panic is
        // not caught.
        match backend.check().await {
            Ok(status) => status,
            Err(error) => {
                tracing::warn!(
                    "Agent backend {} check failed: {}",
                    py_str_repr(backend.id()),
                    error
                );
                BackendStatus::with_message(BackendState::Unreachable, error.to_string())
            }
        }
    }
}
