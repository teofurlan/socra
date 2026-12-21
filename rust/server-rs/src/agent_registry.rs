//! Port of `server/src/socra_server/agent_registry.py`: the registry of agent backends, what the
//! selector shows and what a selection means.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use futures::future::join_all;

use crate::domain::agent::{AgentSelection, BackendInfo, BackendState, BackendStatus};
use crate::ports::AgentBackend;

/// The selection names a backend or model this server does not offer.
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
        write!(f, "Duplicate agent backend id: {}", py_repr(&self.id))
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
    /// The checks run concurrently (Python `asyncio.gather`).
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
                message: format!("Unknown agent backend: {}", py_repr(&selection.backend)),
            });
        };
        let backend = &self.backends[position];
        if !backend.models().iter().any(|m| m.id == selection.model) {
            return Err(UnknownSelection {
                message: format!(
                    "Unknown model {} for backend {}",
                    py_repr(&selection.model),
                    py_repr(&selection.backend)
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
        match backend.check().await {
            Ok(status) => status,
            Err(error) => {
                tracing::warn!(
                    "Agent backend {} check failed: {}",
                    py_repr(backend.id()),
                    error
                );
                BackendStatus::with_message(BackendState::Unreachable, error.to_string())
            }
        }
    }
}

/// Python `repr()` of a `str`, so error texts match `{x!r}` exactly.
///
/// Rust: Python decides "printable" from the Unicode general category (`str.isprintable`); the
/// standard library has no such table, so this treats as non-printable the control characters,
/// the separators (Zs except the space, Zl, Zp), every format character (Cf) of Python 3.14's
/// Unicode 16.0 and the private-use ranges. A character that is merely unassigned (Cn), such as
/// U+2065, is kept as is where Python escapes it.
fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if is_printable(c) => out.push(c),
            c => {
                let code = c as u32;
                if code <= 0xff {
                    out.push_str(&format!("\\x{code:02x}"));
                } else if code <= 0xffff {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    out.push_str(&format!("\\U{code:08x}"));
                }
            }
        }
    }
    out.push(quote);
    out
}

fn is_printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    let code = c as u32;
    !matches!(code,
        0x00ad | 0x0600..=0x0605 | 0x061c | 0x06dd | 0x070f | 0x0890..=0x0891 | 0x08e2 | 0x180e
        | 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x2064 | 0x2066..=0x206f
        | 0xfeff | 0xfff9..=0xfffb | 0x110bd | 0x110cd | 0x13430..=0x1343f | 0x1bca0..=0x1bca3
        | 0x1d173..=0x1d17a | 0xe0001 | 0xe0020..=0xe007f
        | 0xe000..=0xf8ff | 0xf0000..=0xffffd | 0x100000..=0x10fffd)
}
