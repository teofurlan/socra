//! Port of `server/src/socra_server/domain/sentences.py`.
//!
//! Python string indexes count code points, so every index below is a position in a
//! `[char]` slice, never a byte offset.

use std::sync::LazyLock;

use fancy_regex::Regex;

use super::speech::speech_abbreviations;

const TERMINATORS: &str = ".!?…";
const CLOSERS: &str = "\"'”’)]»*_`";
const NEW_SENTENCE_OPENERS: &str = "¿¡\"“([";
/// `_ABBREVIATIONS` without the language's own `SPEECH_ABBREVIATIONS`.
const ABBREVIATIONS: [&str; 23] = [
    "mr", "mrs", "ms", "dr", "prof", "vs", "e.g", "i.e", "fig", "approx", "cf", "st", "jr", "no",
    "inc", "ltd", "corp", "dept", "mt", "sen", "gen", "capt", "rev",
];
/// Ends a sentence only when a capitalised word follows.
const SOFT_STOPS: [&str; 1] = ["etc"];

// ---- Python `str` predicates (the std ones differ on a few characters) ----

/// `str.isspace` for one character: Unicode White_Space plus the separators U+001C to U+001F.
pub(super) fn py_isspace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

static LETTER: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\p{L}$").ok());
static DECIMAL: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\p{Nd}$").ok());

fn class_matches(class: &LazyLock<Option<Regex>>, c: char) -> bool {
    match class.as_ref() {
        Some(re) => re.is_match(c.encode_utf8(&mut [0; 4])).unwrap_or(false),
        None => false,
    }
}

/// `str.isalpha` for one character: general category L.
pub(super) fn py_isalpha(c: char) -> bool {
    class_matches(&LETTER, c)
}

/// Characters with Numeric_Type=Digit that are not decimal digits (superscripts, circled
/// digits and similar), which `str.isdigit` accepts on top of category Nd.
const OTHER_DIGITS: [(u32, u32); 21] = [
    (0xB2, 0xB3),
    (0xB9, 0xB9),
    (0x1369, 0x1371),
    (0x19DA, 0x19DA),
    (0x2070, 0x2070),
    (0x2074, 0x2079),
    (0x2080, 0x2089),
    (0x2460, 0x2468),
    (0x2474, 0x247C),
    (0x2488, 0x2490),
    (0x24EA, 0x24EA),
    (0x24F5, 0x24FD),
    (0x24FF, 0x24FF),
    (0x2776, 0x277E),
    (0x2780, 0x2788),
    (0x278A, 0x2792),
    (0x10A40, 0x10A43),
    (0x10E60, 0x10E68),
    (0x11052, 0x1105A),
    (0x1F100, 0x1F10A),
    (0x1D7CE, 0x1D7FF),
];

/// `str.isdigit` for one character.
pub(super) fn py_isdigit(c: char) -> bool {
    let code = c as u32;
    class_matches(&DECIMAL, c)
        || OTHER_DIGITS
            .iter()
            .any(|&(lo, hi)| (lo..=hi).contains(&code))
}

/// `str.strip()`.
pub(super) fn py_strip(text: &str) -> &str {
    text.trim_matches(py_isspace)
}

// ---- the splitter ----

/// What `_sentence_stop` and `_stop_before_capital` decide at a terminator run.
enum Stop {
    /// The piece ends at this index.
    End(usize),
    /// Not a sentence end; keep scanning from this index.
    Skip(usize),
    /// Cannot tell yet.
    Wait,
}

fn starts_with_fence(buffer: &[char], at: usize) -> bool {
    match buffer.get(at..at + 3) {
        Some(three) => three == ['`'; 3] || three == ['~'; 3],
        None => false,
    }
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// `_BLANK_LINE.match(buffer, i)`: the end of `\n[ \t]*\n` starting at `i`.
fn blank_line_end(buffer: &[char], i: usize) -> Option<usize> {
    let mut j = i + 1;
    while buffer.get(j).copied().is_some_and(is_blank) {
        j += 1;
    }
    (buffer.get(j) == Some(&'\n')).then_some(j + 1)
}

/// `_BLOCK_START.match(buffer, i)`: `\n[ \t]*(?:[-*+]|\d{1,3}[.)]|#{1,6})[ \t]` at `i`.
fn block_start_at(buffer: &[char], i: usize) -> bool {
    let mut j = i + 1;
    while buffer.get(j).copied().is_some_and(is_blank) {
        j += 1;
    }
    let Some(&first) = buffer.get(j) else {
        return false;
    };
    let after = if matches!(first, '-' | '*' | '+') {
        j + 1
    } else if first == '#' {
        let mut k = j;
        while k < j + 6 && buffer.get(k) == Some(&'#') {
            k += 1;
        }
        k
    } else if class_matches(&DECIMAL, first) {
        let mut k = j;
        while k < j + 3
            && buffer
                .get(k)
                .copied()
                .is_some_and(|c| class_matches(&DECIMAL, c))
        {
            k += 1;
        }
        if !matches!(buffer.get(k), Some('.' | ')')) {
            return false;
        }
        k + 1
    } else {
        return false;
    };
    buffer.get(after).copied().is_some_and(is_blank)
}

/// `_fence_end`: the end of a fenced block, a line made only of the opening marker (at least as
/// long).
fn fence_end(buffer: &[char]) -> Option<usize> {
    let marker = *buffer.first()?;
    let opening = buffer.iter().take_while(|&&c| c == marker).count();
    let first_line_end = buffer.iter().position(|&c| c == '\n')?;
    let mut p = first_line_end;
    while p < buffer.len() {
        if buffer[p] == '\n' {
            let mut j = p + 1;
            while buffer.get(j).copied().is_some_and(is_blank) {
                j += 1;
            }
            let run = buffer[j.min(buffer.len())..]
                .iter()
                .take_while(|&&c| c == marker)
                .count();
            if run >= opening {
                j += run;
                while buffer.get(j).copied().is_some_and(is_blank) {
                    j += 1;
                }
                if buffer.get(j) == Some(&'\n') {
                    return Some(j + 1);
                }
            }
        }
        p += 1;
    }
    None
}

/// `_stop_before_capital`.
fn stop_before_capital(buffer: &[char], end: usize) -> Stop {
    let mut follow = end;
    while buffer.get(follow).copied().is_some_and(py_isspace) {
        follow += 1;
    }
    let Some(&next_char) = buffer.get(follow) else {
        return Stop::Wait;
    };
    if next_char.is_uppercase() || NEW_SENTENCE_OPENERS.contains(next_char) || py_isdigit(next_char)
    {
        Stop::End(end)
    } else {
        Stop::Skip(end)
    }
}

fn is_abbreviation(lowered: &str) -> bool {
    ABBREVIATIONS.contains(&lowered) || speech_abbreviations().contains(&lowered)
}

/// `_sentence_stop`: whether the terminator run at `start` ends a sentence.
fn sentence_stop(buffer: &[char], start: usize) -> Stop {
    let mut end = start;
    while end < buffer.len() && TERMINATORS.contains(buffer[end]) {
        end += 1;
    }
    let run = &buffer[start..end];
    while end < buffer.len() && CLOSERS.contains(buffer[end]) {
        end += 1;
    }
    if end >= buffer.len() {
        return Stop::Wait; // cannot tell yet: "memoria." may still become "memoria.txt"
    }
    if !py_isspace(buffer[end]) {
        return Stop::Skip(end);
    }
    if run.contains(&'…') || (run.first() == Some(&'.') && run.len() > 1) {
        return stop_before_capital(buffer, end);
    }
    if run == ['.'] {
        let last_space = buffer[..start].iter().rposition(|&c| c == ' ' || c == '\n');
        let word_start = last_space.map_or(0, |p| p + 1);
        let word: Vec<char> = buffer[word_start..start]
            .iter()
            .copied()
            .skip_while(|c| "([\"'“".contains(*c))
            .collect();
        let lowered: String = word.iter().collect::<String>().to_lowercase();
        if SOFT_STOPS.contains(&lowered.as_str()) {
            return stop_before_capital(buffer, end);
        }
        if is_abbreviation(&lowered) {
            return Stop::Skip(end);
        }
        if let [initial] = word[..]
            && py_isalpha(initial)
            && initial.is_uppercase()
        {
            return Stop::Skip(end); // an initial such as "J. Smith"
        }
        let all_digits = !word.is_empty() && word.iter().all(|&c| py_isdigit(c));
        if all_digits && word.len() <= 3 && (word_start == 0 || buffer[word_start - 1] == '\n') {
            return Stop::Skip(end); // a list number such as "1."
        }
    }
    Stop::End(end)
}

/// `_piece_end`: where the first piece of `buffer` ends, or `None` while it is still open.
fn piece_end(buffer: &[char]) -> Option<usize> {
    if starts_with_fence(buffer, 0) {
        return fence_end(buffer);
    }
    let mut i = 0;
    while i < buffer.len() {
        let c = buffer[i];
        let at_line_start = i == 0 || buffer[i - 1] == '\n';
        if at_line_start && starts_with_fence(buffer, i) {
            return Some(i);
        }
        if c == '\n' {
            if let Some(end) = blank_line_end(buffer, i) {
                return Some(end);
            }
            if block_start_at(buffer, i) {
                return Some(i);
            }
        } else if TERMINATORS.contains(c) {
            match sentence_stop(buffer, i) {
                Stop::Wait => return None,
                Stop::End(end) => return Some(end),
                Stop::Skip(resume) => {
                    i = resume;
                    continue;
                }
            }
        }
        i += 1;
    }
    None
}

/// Port of class `SentenceSplitter` (`server/src/socra_server/domain/sentences.py:34`): holds the instance state.
pub struct SentenceSplitter {
    buffer: String,
}

impl SentenceSplitter {
    /// Port of `SentenceSplitter` constructor (`server/src/socra_server/domain/sentences.py:34`).
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            buffer: String::new(),
        })
    }

    /// Port of `SentenceSplitter.feed` (`server/src/socra_server/domain/sentences.py:38`).
    pub fn feed(&mut self, text: String) -> Result<Vec<String>, String> {
        self.buffer.push_str(&text);
        let mut pieces = Vec::new();
        loop {
            self.buffer = self.buffer.trim_start_matches(py_isspace).to_owned();
            let chars: Vec<char> = self.buffer.chars().collect();
            let Some(end) = piece_end(&chars) else {
                return Ok(pieces);
            };
            let head: String = chars[..end].iter().collect();
            let piece = py_strip(&head).to_owned();
            self.buffer = chars[end..].iter().collect();
            if !piece.is_empty() {
                pieces.push(piece);
            }
        }
    }

    /// Port of `SentenceSplitter.flush` (`server/src/socra_server/domain/sentences.py:51`).
    pub fn flush(&mut self) -> Result<Vec<String>, String> {
        let rest = py_strip(&self.buffer).to_owned();
        self.buffer.clear();
        Ok(if rest.is_empty() {
            Vec::new()
        } else {
            vec![rest]
        })
    }
}

/// Port of `split_sentences` (`server/src/socra_server/domain/sentences.py:57`).
pub fn split_sentences(text: String) -> Result<Vec<String>, String> {
    let mut splitter = SentenceSplitter::new()?;
    let mut pieces = splitter.feed(text)?;
    pieces.extend(splitter.flush()?);
    Ok(pieces)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<String> {
        split_sentences(text.to_owned()).unwrap_or_default()
    }

    #[test]
    fn splits_plain_sentences() {
        assert_eq!(split("Hola. Qué tal? Bien"), ["Hola.", "Qué tal?", "Bien"]);
    }

    #[test]
    fn abbreviations_and_initials_do_not_end_a_sentence() {
        assert_eq!(
            split("Dr. Smith vino. J. Smith no."),
            ["Dr. Smith vino.", "J. Smith no."]
        );
    }

    #[test]
    fn spanish_abbreviations_hold_only_when_spanish_is_active() {
        // The language's own abbreviations come from SOCRA_LANGUAGE at start.
        let expected: &[&str] = if super::super::speech::LANGUAGE.code == "es" {
            &["El sr. López llegó."]
        } else {
            &["El sr.", "López llegó."]
        };
        assert_eq!(split("El sr. López llegó."), expected);
    }

    #[test]
    fn etc_needs_a_capital_after_it() {
        assert_eq!(split("a, b, etc. y más."), ["a, b, etc. y más."]);
        assert_eq!(split("a, b, etc. Luego."), ["a, b, etc.", "Luego."]);
    }

    #[test]
    fn fenced_code_is_its_own_piece() {
        assert_eq!(
            split("Antes.\n```\ncode. x\n```\nDespués."),
            ["Antes.", "```\ncode. x\n```", "Después."]
        );
    }

    #[test]
    fn list_items_and_headings_start_pieces() {
        assert_eq!(split("Intro\n- uno\n- dos"), ["Intro", "- uno", "- dos"]);
    }

    #[test]
    fn splitter_waits_for_the_character_after_a_period() {
        let mut splitter = SentenceSplitter::new().unwrap_or_else(|_| SentenceSplitter {
            buffer: String::new(),
        });
        assert_eq!(splitter.feed("memoria.".to_owned()), Ok(vec![]));
        assert_eq!(splitter.feed("txt es".to_owned()), Ok(vec![]));
        assert_eq!(splitter.flush(), Ok(vec!["memoria.txt es".to_owned()]));
        assert_eq!(splitter.flush(), Ok(vec![]));
    }
}
