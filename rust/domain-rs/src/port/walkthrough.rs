//! Port of `server/src/socra_server/domain/walkthrough.py` (`parse_command` and its tables).

use std::collections::HashMap;
use std::sync::LazyLock;

use serde_json::Value;
use unicode_normalization::{UnicodeNormalization, char::canonical_combining_class};

use super::speech::{speech_command_phrases, speech_polite_words};

/// Port of `_PHRASES`, in the dict's order, before the language's own phrases are appended.
const PHRASES: [(&str, &[&str]); 6] = [
    ("pause", &["pause", "wait", "hold on"]),
    (
        "repeat",
        &[
            "repeat",
            "repeat that",
            "repeat it",
            "again",
            "say that again",
            "say it again",
        ],
    ),
    (
        "back",
        &["back", "go back", "previous", "previous step", "step back"],
    ),
    (
        "next",
        &["next", "next step", "skip", "skip this", "go next"],
    ),
    (
        "resume",
        &[
            "continue",
            "resume",
            "go on",
            "keep going",
            "carry on",
            "go ahead",
        ],
    ),
    (
        "stop",
        &[
            "stop",
            "stop it",
            "end",
            "thats enough",
            "enough",
            "done",
            "quit",
        ],
    ),
];

fn is_polite(word: &str) -> bool {
    word == "please" || speech_polite_words().contains(&word)
}

/// Port of `_normalize`.
fn normalize(text: &str) -> String {
    let folded: String = text
        .to_lowercase()
        .nfkd()
        .filter(|&c| canonical_combining_class(c) == 0)
        .filter(|&c| c != '\'' && c != '\u{2019}')
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                ' '
            }
        })
        .collect();
    folded
        .split_whitespace()
        .filter(|w| !is_polite(w))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Port of `_LOOKUP`: a later phrase with the same normal form replaces an earlier one.
static LOOKUP: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    let mut lookup = HashMap::new();
    for (command, base) in PHRASES {
        let extra = speech_command_phrases()
            .iter()
            .filter(|(name, _)| *name == command)
            .flat_map(|(_, phrases)| phrases.iter());
        for phrase in base.iter().chain(extra) {
            lookup.insert(normalize(phrase), command);
        }
    }
    lookup
});

/// Port of `parse_command`: map a whole utterance to a walkthrough command, or `None`.
pub fn parse_command(text: String) -> Result<Option<Value>, String> {
    Ok(LOOKUP
        .get(&normalize(&text))
        .map(|command| Value::String((*command).to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(text: &str) -> Option<String> {
        parse_command(text.to_string())
            .unwrap()
            .map(|v| v.as_str().unwrap_or_default().to_string())
    }

    #[test]
    fn english_phrases_map_to_commands() {
        assert_eq!(command("Go back").as_deref(), Some("back"));
        assert_eq!(command("that's enough!").as_deref(), Some("stop"));
    }

    #[test]
    fn spanish_phrases_map_to_commands_only_when_spanish_is_active() {
        // The language's own phrases and polite words come from SOCRA_LANGUAGE at start.
        let spanish = super::super::speech::LANGUAGE.code == "es";
        assert_eq!(
            command("Por favor, repítelo").as_deref(),
            spanish.then_some("repeat")
        );
        assert_eq!(command("para").as_deref(), spanish.then_some("stop"));
    }

    #[test]
    fn only_a_whole_utterance_is_a_command() {
        assert_eq!(command("please go back to the start"), None);
        assert_eq!(command(""), None);
    }
}
