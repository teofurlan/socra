//! Python's `repr()` of a `str`, shared by every ported module that builds an error text or a
//! message from one.

use unicode_general_category::{GeneralCategory as Gc, get_general_category};

/// `str.isprintable` for one character: only the space and the categories outside "Other"
/// and "Separator" print as themselves.
fn is_printable(c: char) -> bool {
    c == ' '
        || !matches!(
            get_general_category(c),
            Gc::Control
                | Gc::Format
                | Gc::Surrogate
                | Gc::PrivateUse
                | Gc::Unassigned
                | Gc::LineSeparator
                | Gc::ParagraphSeparator
                | Gc::SpaceSeparator
        )
}

/// `repr()` of a `str`: single quotes unless the text holds a single quote and no double quote;
/// backslashes and the chosen quote escaped; non-printable characters as `\xhh`, `\uhhhh` or
/// `\Uhhhhhhhh`.
pub(super) fn py_repr(text: &str) -> String {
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
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if is_printable(c) => out.push(c),
            c => {
                let n = u32::from(c);
                match n {
                    0..=0xff => out.push_str(&format!("\\x{n:02x}")),
                    0x100..=0xffff => out.push_str(&format!("\\u{n:04x}")),
                    _ => out.push_str(&format!("\\U{n:08x}")),
                }
            }
        }
    }
    out.push(quote);
    out
}

#[cfg(test)]
mod tests {
    use super::py_repr;

    #[test]
    fn quotes_follow_python() {
        assert_eq!(py_repr("fr"), "'fr'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("a'b\"c"), "'a\\'b\"c'");
        assert_eq!(py_repr("a\\b\n"), "'a\\\\b\\n'");
    }

    #[test]
    fn non_printable_characters_are_escaped() {
        assert_eq!(py_repr("\u{378}"), "'\\u0378'");
        assert_eq!(py_repr("\u{110bd}"), "'\\U000110bd'");
        assert_eq!(py_repr("\u{1d173}"), "'\\U0001d173'");
        assert_eq!(py_repr("\u{7f}\u{a0}\u{2028}"), "'\\x7f\\xa0\\u2028'");
        assert_eq!(py_repr("é ñ"), "'é ñ'");
    }
}
