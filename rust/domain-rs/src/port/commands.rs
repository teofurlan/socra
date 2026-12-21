//! Port of `server/src/socra_server/domain/commands.py`.

use std::collections::HashMap;

use super::vocabulary::{is_word_char, py_isspace, sound_key};

const MAX_NAME_WORDS: usize = 4;

/// Whether `c` matches the pattern letter `p` under `re.IGNORECASE`: same simple lowercase, or
/// the one equivalence `re` adds for the letters used here (`s` and the long s).
fn same_letter(c: char, p: char) -> bool {
    let lower = c.to_lowercase().next().unwrap_or(c);
    lower == p || (p == 's' && lower == '\u{17f}')
}

/// Length in bytes of the `barra`/`bárra`/`slash` prefix at the start of `text`, when a word
/// boundary follows it (the original's `\b`).
fn spoken_prefix(text: &str) -> Option<usize> {
    // `b[aá]rra` is two spellings.
    for pattern in ["bárra", "barra", "slash"] {
        let mut chars = text.char_indices();
        let mut end = 0;
        let matched = pattern.chars().all(|p| match chars.next() {
            Some((i, c)) if same_letter(c, p) => {
                end = i + c.len_utf8();
                true
            }
            _ => false,
        });
        if matched && !text[end..].chars().next().is_some_and(is_word_char) {
            return Some(end);
        }
    }
    None
}

fn is_separator(c: char) -> bool {
    py_isspace(c) || matches!(c, ',' | '.' | ':' | ';')
}

/// Port of `spoken_command`: `text` as "/name rest" when it starts with "barra"/"slash"
/// followed by a known command's name (compared by sound); else as heard.
pub fn spoken_command(text: String, names: Vec<String>) -> Result<String, String> {
    let body = text.trim_start_matches(py_isspace);
    let Some(prefix) = spoken_prefix(body) else {
        return Ok(text);
    };
    let rest = body[prefix..].trim_start_matches(is_separator);
    let rest = rest.trim_end_matches(py_isspace);
    let mut by_sound: HashMap<String, &str> = HashMap::new();
    for name in &names {
        let key = sound_key(name.clone())?;
        if !key.is_empty() {
            by_sound.entry(key).or_insert(name);
        }
    }
    if by_sound.is_empty() {
        return Ok(text);
    }
    let mut words: Vec<(usize, usize)> = Vec::new();
    let mut start = None;
    for (i, c) in rest.char_indices() {
        match (is_separator(c), start) {
            (false, None) => start = Some(i),
            (true, Some(s)) => {
                words.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        words.push((s, rest.len()));
    }
    // The longest run of words wins: "code review" before "code".
    for count in (1..=MAX_NAME_WORDS.min(words.len())).rev() {
        let heard: Vec<&str> = words[..count].iter().map(|&(s, e)| &rest[s..e]).collect();
        if let Some(name) = by_sound.get(&sound_key(heard.join(" "))?) {
            let tail = &rest[words[count - 1].1..];
            let argument = tail.trim_start_matches([' ', ',', '.', ':', ';', '\t', '\r', '\n']);
            return Ok(if argument.is_empty() {
                format!("/{name}")
            } else {
                format!("/{name} {argument}")
            });
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> String {
        spoken_command(
            text.to_string(),
            vec!["tdd".into(), "code review".into(), "code".into()],
        )
        .unwrap()
    }

    #[test]
    fn known_command_becomes_a_slash_command() {
        assert_eq!(run("barra tdd arregla esto"), "/tdd arregla esto");
        assert_eq!(run("Slash T D D"), "/tdd");
        assert_eq!(run("  bárra, code review: ahora"), "/code review ahora");
    }

    #[test]
    fn longest_name_wins() {
        assert_eq!(run("slash code review"), "/code review");
        assert_eq!(run("slash code x"), "/code x");
    }

    #[test]
    fn anything_else_is_returned_as_heard() {
        assert_eq!(run("barras tdd"), "barras tdd");
        assert_eq!(run("barra"), "barra");
        assert_eq!(run("barra ,"), "barra ,");
        assert_eq!(run("barra desconocido"), "barra desconocido");
        assert_eq!(
            spoken_command("slash tdd".into(), vec![]).unwrap(),
            "slash tdd"
        );
    }
}
