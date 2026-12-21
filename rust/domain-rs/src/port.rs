//! The Rust port of `server/src/socra_server/domain/`.
//!
//! Replace each `unimplemented!` with the port of the source function. Return `Err` where
//! the source throws or raises: the caller gets an error there too. After changing a
//! signature, run `rust-anything refresh` to regenerate the bindings. `rust-anything diff` checks
//! behavior against what the source recorded.

#![forbid(unsafe_code)]

use serde_json::Value;

mod commands;
mod glossary;
mod handoff;
mod options;
mod prediction;
mod pyrepr;
mod scene_guide;
mod sentences;
mod speakable;
mod speech;
mod structures;
mod vocabulary;
mod walkthrough;

/// Port of `spoken_command`: `text` as "/name rest" when it starts with "barra"/"slash"
/// followed by a known command's name (compared by sound); else as heard.
pub fn spoken_command(text: String, names: Vec<String>) -> Result<String, String> {
    commands::spoken_command(text, names)
}

/// Port of `load_glossary`: the terms file, or the built-in defaults when there is none.
pub fn load_glossary(path: Option<Value>) -> Result<Value, String> {
    glossary::load_glossary(path)
}

/// Port of `speech_segments`: stretches in the speech language and glossary matches (longest
/// term first). `terms` is any value, as in the original: odd shapes raise its errors.
pub fn speech_segments(text: String, terms: Value) -> Result<Vec<Value>, String> {
    glossary::speech_segments(text, terms)
}

/// Port of `retry_prompt` (`server/src/socra_server/domain/handoff.py:50`).
pub fn retry_prompt(missing: Vec<String>) -> Result<String, String> {
    handoff::retry_prompt(missing)
}

/// Port of `normalize`: lowercase, strip accents and punctuation, collapse whitespace.
pub fn normalize(text: String) -> Result<String, String> {
    options::normalize(text)
}

/// Port of `match_option`: the one option the answer names, or `None` when none or several fit.
pub fn match_option(transcript: String, options: Vec<String>) -> Result<Option<String>, String> {
    options::match_option(transcript, options)
}

/// Port of `parse_options`: the stripped options and the errors, as the `$tuple` marker.
pub fn parse_options(options: Value, multiple: bool) -> Result<Value, String> {
    options::parse_options(options, multiple)
}

/// Port of `describe` (`server/src/socra_server/domain/prediction.py:35`).
pub fn describe(last: Value) -> Result<String, String> {
    prediction::describe(last)
}

/// Port of `scene_guide` (`server/src/socra_server/domain/scene_guide.py:128`).
pub fn scene_guide(topic: String) -> Result<String, String> {
    scene_guide::scene_guide(topic)
}

/// Port of `split_sentences` (`server/src/socra_server/domain/sentences.py:57`).
pub fn split_sentences(text: String) -> Result<Vec<String>, String> {
    sentences::split_sentences(text)
}

/// Port of class `SentenceSplitter` (`server/src/socra_server/domain/sentences.py:34`).
pub struct SentenceSplitter(sentences::SentenceSplitter);

impl SentenceSplitter {
    /// Port of `SentenceSplitter` constructor (`server/src/socra_server/domain/sentences.py:34`).
    pub fn new() -> Result<Self, String> {
        sentences::SentenceSplitter::new().map(Self)
    }

    /// Port of `SentenceSplitter.feed` (`server/src/socra_server/domain/sentences.py:38`).
    pub fn feed(&mut self, text: String) -> Result<Vec<String>, String> {
        self.0.feed(text)
    }

    /// Port of `SentenceSplitter.flush` (`server/src/socra_server/domain/sentences.py:51`).
    pub fn flush(&mut self) -> Result<Vec<String>, String> {
        self.0.flush()
    }
}

/// Port of `speakable_text` (`server/src/socra_server/domain/speakable.py:103`).
///
/// `paths` defaults to `None` in the source.
pub fn speakable_text(
    markdown: String,
    paths: &mut Option<serde_json::Value>,
) -> Result<String, String> {
    speakable::speakable_text(markdown, paths)
}

/// Port of `item_problem` (`server/src/socra_server/domain/structures.py:59`).
pub fn item_problem(value: Value) -> Result<Option<String>, String> {
    structures::item_problem(value)
}

/// Port of `initial_state` (`server/src/socra_server/domain/structures.py:106`).
pub fn initial_state(params: Value) -> Result<Value, String> {
    structures::initial_state(params)
}

/// Port of `hash_value` (`server/src/socra_server/domain/structures.py:217`).
///
/// Under `mod` the key itself comes back, whatever its type; any other rule adds code points.
pub fn hash_value(rule: String, key: Value) -> Result<Value, String> {
    structures::hash_value(rule, key)
}

/// Port of `reduce` (`server/src/socra_server/domain/structures.py:330`).
pub fn reduce(state: Value, op: String, args: Value) -> Result<Value, String> {
    structures::reduce(state, op, args)
}

/// Port of `parse_args` (`server/src/socra_server/domain/structures.py:344`).
///
/// Returns the Python tuple `(args, problems)` in its marker form.
pub fn parse_args(params: Value, op: String, raw: Value) -> Result<Value, String> {
    structures::parse_args(params, op, raw)
}

/// Port of `sound_key`: a rough phonetic key.
pub fn sound_key(text: String) -> Result<String, String> {
    vocabulary::sound_key(text)
}

/// Port of `correct_terms`: near misses of `terms` written as the terms; earlier terms win.
pub fn correct_terms(text: String, terms: Vec<String>) -> Result<String, String> {
    vocabulary::correct_terms(text, terms)
}

/// Port of `parse_command`: map a whole utterance to a walkthrough command, or `None`.
pub fn parse_command(text: String) -> Result<Option<Value>, String> {
    walkthrough::parse_command(text)
}
