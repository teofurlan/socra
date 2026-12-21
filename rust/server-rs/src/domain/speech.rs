//! Port of the part of `server/src/socra_server/domain/speech.py` that names the language:
//! `resolve_language`, `SPEECH_LANGUAGE` and `SPEECH_LANGUAGE_NAME`.
//!
//! Python reads `SOCRA_LANGUAGE` once, at import, into module constants that the mode
//! instructions and the scene guide interpolate (ADR-007). Texts that depend on it take a
//! [`Language`] here, so a test states the language it checks and never reads the machine's
//! environment; [`language`] is the thin wrapper that reads the variable once, like the import.
//!
//! // Rust: only the code and the name of each language row are ported (the voice, hallucination
//! and command-phrase fields belong to a later wave).

use std::sync::OnceLock;

use crate::pyfmt::{py_str_repr, py_strip};

pub const LANGUAGE_ENV: &str = "SOCRA_LANGUAGE";
pub const DEFAULT_LANGUAGE: Language = Language::En;

/// A row of Python's `LANGUAGES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    En,
    Es,
}

impl Language {
    /// Every language, in the order of Python's `LANGUAGES`.
    pub const ALL: [Language; 2] = [Language::En, Language::Es];

    /// `Language.code`.
    pub fn code(self) -> &'static str {
        match self {
            Language::En => "en",
            Language::Es => "es",
        }
    }

    /// `Language.name`: the language as the agent is told to reply in it.
    pub fn name(self) -> &'static str {
        match self {
            Language::En => "English",
            Language::Es => "Spanish",
        }
    }
}

/// Port of `resolve_language`: the row for `code`; an empty, blank or unknown value gives the
/// default (an unknown one also logs a warning, as Python does).
pub fn resolve_language(code: Option<&str>) -> Language {
    let wanted = py_strip(code.unwrap_or("")).to_lowercase();
    if wanted.is_empty() {
        return DEFAULT_LANGUAGE;
    }
    match Language::ALL.into_iter().find(|l| l.code() == wanted) {
        Some(language) => language,
        None => {
            let known: Vec<&str> = Language::ALL.iter().map(|l| l.code()).collect();
            tracing::warn!(
                "Ignoring unknown {LANGUAGE_ENV}={}; using {} (known: {})",
                py_str_repr(code.unwrap_or("")),
                DEFAULT_LANGUAGE.code(),
                known.join(", "),
            );
            DEFAULT_LANGUAGE
        }
    }
}

/// Port of `LANGUAGE`: the language of `SOCRA_LANGUAGE`, read once.
pub fn language() -> Language {
    static LANGUAGE: OnceLock<Language> = OnceLock::new();
    *LANGUAGE.get_or_init(|| {
        let value = std::env::var_os(LANGUAGE_ENV);
        resolve_language(value.as_ref().map(|v| v.to_string_lossy()).as_deref())
    })
}

/// Port of `SPEECH_LANGUAGE`.
pub fn speech_language() -> &'static str {
    language().code()
}

/// Port of `SPEECH_LANGUAGE_NAME`.
pub fn speech_language_name() -> &'static str {
    language().name()
}
