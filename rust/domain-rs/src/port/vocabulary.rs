//! Port of `server/src/socra_server/domain/vocabulary.py`, plus the Python string helpers the
//! other ported modules share (`str.isspace`, `str.strip`, `repr`, `\w`).

use std::collections::HashMap;

use unicode_general_category::{GeneralCategory as Gc, get_general_category};
use unicode_normalization::UnicodeNormalization;

const MAX_WORDS: usize = 3;
const MIN_KEY_LENGTH: usize = 4;
const MIN_SINGLE_WORD_KEY_LENGTH: usize = 5;
const ALIASES: [(&str, &str); 1] = [("cloud code", "Claude Code")];
const SOUNDS: [(&str, &str); 5] = [
    ("ph", "f"),
    ("qu", "k"),
    ("ch", "x"),
    ("sh", "x"),
    ("ll", "y"),
];

/// `str.isspace` for one character: Rust's White_Space plus the separators U+001C to U+001F.
pub(super) fn py_isspace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str.strip()`.
pub(super) fn py_strip(text: &str) -> &str {
    text.trim_matches(py_isspace)
}

/// The regex `\w` of Python's `re` for `str`: letters, numbers and the underscore.
pub(super) fn is_word_char(c: char) -> bool {
    use Gc::*;
    c == '_'
        || matches!(
            get_general_category(c),
            UppercaseLetter
                | LowercaseLetter
                | TitlecaseLetter
                | ModifierLetter
                | OtherLetter
                | DecimalNumber
                | LetterNumber
                | OtherNumber
        )
}

/// Port of `sound_key`: a rough phonetic key.
pub fn sound_key(text: String) -> Result<String, String> {
    Ok(key_of(&text))
}

fn key_of(text: &str) -> String {
    // Marks are dropped by the ASCII filter, as the original's `Mn` filter plus its regex do.
    let mut key: String = text
        .to_lowercase()
        .nfd()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    for (written, sound) in SOUNDS {
        key = key.replace(written, sound);
    }
    let chars: Vec<char> = key.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    for (i, &c) in chars.iter().enumerate() {
        let mapped = match c {
            'c' if matches!(chars.get(i + 1), Some('e' | 'i')) => 's',
            'c' | 'q' => 'k',
            'z' => 's',
            'v' => 'b',
            'w' => 'u',
            'h' => continue,
            other => other,
        };
        if out.last() != Some(&mapped) {
            out.push(mapped);
        }
    }
    out.into_iter().collect()
}

/// Port of `correct_terms`: near misses of `terms` written as the terms; earlier terms win.
pub fn correct_terms(text: String, terms: Vec<String>) -> Result<String, String> {
    if terms.is_empty() || text.is_empty() {
        return Ok(text);
    }
    let mut index: HashMap<String, String> = HashMap::new();
    let known = terms.iter().map(|t| (t.as_str(), t.as_str()));
    for (heard_as, term) in known.chain(ALIASES) {
        let key = key_of(heard_as);
        if key.chars().count() >= MIN_KEY_LENGTH {
            index.entry(key).or_insert_with(|| term.to_string());
        }
    }
    let words = word_spans(&text);
    let mut out = String::new();
    let mut cursor = 0;
    let mut i = 0;
    while i < words.len() {
        let Some((count, term)) = longest_match(&text, &words, i, &index) else {
            i += 1;
            continue;
        };
        let (start, end) = (words[i].0, words[i + count - 1].1);
        if !same_term(&text[start..end], term) {
            out.push_str(&text[cursor..start]);
            out.push_str(term);
            cursor = end;
        }
        i += count;
    }
    out.push_str(&text[cursor..]);
    Ok(out)
}

/// Byte spans of the `\w+` runs of `text`.
pub(super) fn word_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        match (is_word_char(c), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                spans.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        spans.push((s, text.len()));
    }
    spans
}

fn longest_match<'a>(
    text: &str,
    words: &[(usize, usize)],
    i: usize,
    index: &'a HashMap<String, String>,
) -> Option<(usize, &'a str)> {
    for count in (1..=MAX_WORDS.min(words.len() - i)).rev() {
        let run = &words[i..i + count];
        // Words join only across plain spaces, never across punctuation.
        if run
            .windows(2)
            .any(|w| !py_strip(&text[w[0].1..w[1].0]).is_empty())
        {
            continue;
        }
        let joined: String = run.iter().map(|&(s, e)| &text[s..e]).collect();
        let key = key_of(&joined);
        if count == 1 && key.chars().count() < MIN_SINGLE_WORD_KEY_LENGTH {
            continue;
        }
        if let Some(term) = index.get(&key) {
            return Some((count, term));
        }
    }
    None
}

/// Already right: written the same, or a lowercase term heard with other capitals.
fn same_term(heard: &str, term: &str) -> bool {
    heard == term || (term == term.to_lowercase() && heard.to_lowercase() == term)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(text: &str) -> String {
        sound_key(text.to_string()).unwrap()
    }

    #[test]
    fn spellings_that_sound_alike_share_a_key() {
        assert_eq!(key("Sócra"), key("so cra"));
        assert_eq!(key("Sócra"), key("Zokra"));
        assert_eq!(key("Philip"), key("filip"));
        assert_eq!(key("ceci"), "sesi");
    }

    #[test]
    fn corrects_near_misses_but_not_real_words() {
        let terms = vec!["Socra".to_string(), "WebSocket".to_string()];
        let fix = |t: &str| correct_terms(t.to_string(), terms.clone()).unwrap();
        assert_eq!(fix("hola socrá"), "hola Socra");
        assert_eq!(fix("un web socket"), "un WebSocket");
        assert_eq!(fix("la sobra"), "la sobra");
        assert_eq!(fix("cloud code"), "Claude Code");
        assert_eq!(fix("Socra"), "Socra");
    }

    #[test]
    fn words_do_not_join_across_punctuation() {
        let terms = vec!["WebSocket".to_string()];
        assert_eq!(
            correct_terms("web, socket".into(), terms).unwrap(),
            "web, socket"
        );
    }
}
