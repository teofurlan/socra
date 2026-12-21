//! Python's value semantics for the JSON an agent sends to a Socra tool.
//!
//! The tool handlers of `socra_tools.py` coerce arguments with Python's own rules: `str(x)`,
//! `int(x)`, truthiness (`x or default`), `str.strip()`. A tool argument is a JSON value, so the
//! helpers here take a `serde_json::Value` and give what Python gives for the value
//! `json.loads` would have produced from the same text. The Unicode-dependent parts (what
//! `strip` removes, what `repr` escapes, which characters `int` reads as digits) are checked over
//! every code point against `tests/fixtures/pyunicode.json`, produced by Python
//! (`tests/fixtures/generate_pyunicode.py`); the rest against `tests/fixtures/pyfmt_cases.json`.
//!
//! Adapted from `rust/domain-rs/src/port/pyrepr.rs` (`py_repr`, `is_printable`) and
//! `port/sentences.rs` (`py_strip`), which are gate-verified against Python; the rest is new.
//! `domain-rs` is not a dependency (ADR-009).
//!
//! // Rust: an int beyond `i64` is `PyInt::Huge`, since a port argument is an `i64`. Without
//! `arbitrary_precision`, an int beyond `u64` (or below `i64::MIN`) arrives as a rounded float
//! (`100000000000000000000` is `1e20`: `py_str` gives `1e+20` and `py_is_int` is false) and a JSON
//! `-0` as `-0.0` (Python: the int `0`); NaN, Infinity and a float text beyond `f64` (`1e400`)
//! are rejected by `serde_json`. A later wave owns that boundary.

use serde_json::Value;
use unicode_general_category::{GeneralCategory as Gc, get_general_category};

/// `str.isspace` for one character (what `str.strip()` removes). Not `char::is_whitespace`:
/// Python also counts the separators U+001C to U+001F.
pub fn py_isspace(c: char) -> bool {
    matches!(
        c,
        '\t'..='\r'
            | '\x1c'..='\x1f'
            | ' '
            | '\u{85}'
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
    )
}

/// `str.strip()` with no argument.
pub fn py_strip(text: &str) -> &str {
    text.trim_matches(py_isspace)
}

/// `str.isprintable` for one character: only the space and the categories outside "Other" and
/// "Separator" print as themselves.
pub fn py_is_printable(c: char) -> bool {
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
pub fn py_str_repr(text: &str) -> String {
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
            c if py_is_printable(c) => out.push(c),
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

/// Python's `repr` picks, among the shortest digit strings that read back as `x`, the one closest
/// to `x`, and on an exact tie the one with an even last digit. Rust's shortest digits break an
/// exact tie the other way for some numbers (`787333115299540.25` is `.2` in Python, `.3` in Rust),
/// so this swaps them for the neighbouring candidate when that is the even one.
///
/// `shortest` are Rust's digits of `x` (`x > 0`, finite) with decimal exponent `exp10`. The tie is
/// found with exact arithmetic: `format!` prints the exact decimal expansion of an `f64`.
fn even_tie_digits(x: f64, shortest: &str, exp10: i32) -> String {
    let n = shortest.len();
    let last_odd = shortest
        .as_bytes()
        .last()
        .is_some_and(|d| (d - b'0') % 2 == 1);
    if !last_odd {
        // An even last digit stays: it is the even one of a tie, or no tie is involved.
        return shortest.to_string();
    }
    // A tie needs an exact expansion of n + 1 digits ending in 5: a cheap filter first.
    let rounded = format!("{:.*e}", n, x);
    if !rounded
        .split_once('e')
        .is_some_and(|(m, _)| m.ends_with('5'))
    {
        return shortest.to_string();
    }
    let exact = format!("{x:.1100e}");
    let Some((exact_mantissa, _)) = exact.split_once('e') else {
        return shortest.to_string();
    };
    let exact_digits: String = exact_mantissa.chars().filter(|c| *c != '.').collect();
    let (head, tail) = exact_digits.split_at(n + 1);
    if !head.ends_with('5') || tail.bytes().any(|b| b != b'0') {
        return shortest.to_string();
    }
    // `x` is exactly halfway between `lower` and `lower + 1` (n digits); both are as close.
    let lower = &head[..n];
    let Ok(lower_value) = lower.parse::<u64>() else {
        return shortest.to_string();
    };
    let other_value = if shortest == lower {
        lower_value + 1
    } else {
        lower_value
    };
    let other = format!("{other_value:0n$}");
    if other.len() != n {
        return shortest.to_string();
    }
    let candidate = format!("{}.{}e{exp10}", &other[..1], &other[1..]);
    match candidate.parse::<f64>() {
        Ok(back) if back == x => other,
        _ => shortest.to_string(),
    }
}

/// `repr()` of a `float`: the shortest text that reads back as the same number, in scientific
/// notation when the decimal exponent is below -4 or above 15 (`1e+16`, `1e-05`).
pub fn py_float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".to_string();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    let sign = if x.is_sign_negative() { "-" } else { "" };
    if x == 0.0 {
        return format!("{sign}0.0");
    }
    // `{:e}` prints the shortest digits that round-trip: `d.ddde<exp>`.
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp10: i32 = exp.parse().unwrap_or(0);
    let shortest: String = mantissa.chars().filter(|c| *c != '.').collect();
    let digits = even_tie_digits(x.abs(), &shortest, exp10);
    let count = i32::try_from(digits.len()).unwrap_or(i32::MAX);
    let decpt = exp10 + 1;
    let body = if !(-3..=16).contains(&decpt) {
        let (first, rest) = digits.split_at(1);
        let fraction = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let exponent_sign = if exp10 < 0 { '-' } else { '+' };
        format!("{first}{fraction}e{exponent_sign}{:02}", exp10.abs())
    } else if decpt <= 0 {
        format!(
            "0.{}{digits}",
            "0".repeat(usize::try_from(-decpt).unwrap_or(0))
        )
    } else if decpt >= count {
        format!(
            "{digits}{}.0",
            "0".repeat(usize::try_from(decpt - count).unwrap_or(0))
        )
    } else {
        let (whole, fraction) = digits.split_at(usize::try_from(decpt).unwrap_or(0));
        format!("{whole}.{fraction}")
    };
    format!("{sign}{body}")
}

/// `repr(x)` of the Python value `json.loads` gives for `value`.
pub fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                py_float_repr(n.as_f64().unwrap_or(f64::NAN))
            }
        }
        Value::String(s) => py_str_repr(s),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(map) => {
            let inner: Vec<String> = map
                .iter()
                .map(|(key, item)| format!("{}: {}", py_str_repr(key), py_repr(item)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

/// `str(x)` of the Python value `json.loads` gives for `value`: a string as it is, anything else
/// as its `repr`.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// Truthiness: `None`, `False`, zero, `""`, `[]` and `{}` are false.
pub fn py_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_none_or(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// `isinstance(x, int)`: an int or a bool (a bool is an int in Python), not a float.
pub fn py_is_int(value: &Value) -> bool {
    match value {
        Value::Bool(_) => true,
        Value::Number(n) => n.is_i64() || n.is_u64(),
        _ => false,
    }
}

/// An exception Python would raise: its class name and `str(exc)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyException {
    pub class: &'static str,
    pub message: String,
}

impl std::fmt::Display for PyException {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.class, self.message)
    }
}

impl std::error::Error for PyException {}

impl PyException {
    /// True for the two classes `except (TypeError, ValueError)` catches.
    pub fn is_type_or_value_error(&self) -> bool {
        matches!(self.class, "TypeError" | "ValueError")
    }
}

/// The result of `int(x)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PyInt {
    Fits(i64),
    /// An int beyond `i64`; only its sign is kept.
    Huge {
        negative: bool,
    },
}

impl PyInt {
    /// The value, clamped to the `i64` range.
    pub fn saturating_i64(self) -> i64 {
        match self {
            PyInt::Fits(n) => n,
            PyInt::Huge { negative: true } => i64::MIN,
            PyInt::Huge { negative: false } => i64::MAX,
        }
    }
}

/// The decimal digit value Python's `int()` reads a character as (`unicodedata.decimal`), or `None`.
pub fn py_decimal(c: char) -> Option<u32> {
    if let Some(d) = c.to_digit(10) {
        return Some(d);
    }
    if c.is_ascii() || get_general_category(c) != Gc::DecimalNumber {
        return None;
    }
    // Every set of decimal digits is ten consecutive code points from zero to nine, and sets
    // can follow each other, so the value is the distance from the start of the run, mod 10.
    let mut steps = 0u32;
    let mut at = u32::from(c);
    while at > 0 {
        match char::from_u32(at - 1) {
            Some(previous) if get_general_category(previous) == Gc::DecimalNumber => {
                steps += 1;
                at -= 1;
            }
            _ => break,
        }
    }
    Some(steps % 10)
}

/// CPython's limit on the digits of a decimal string `int()` converts (`sys.get_int_max_str_digits`).
const MAX_STR_DIGITS: usize = 4300;

fn ascii_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

fn invalid_literal(original: &str) -> PyException {
    // CPython formats the literal with `%.200R`: the repr cut at 200 characters.
    let repr: String = py_str_repr(original).chars().take(200).collect();
    PyException {
        class: "ValueError",
        message: format!("invalid literal for int() with base 10: {repr}"),
    }
}

/// `int(text)` for a `str`.
fn int_from_str(original: &str) -> Result<PyInt, PyException> {
    // CPython first turns Unicode spaces into ' ' and decimal digits into ASCII digits; any other
    // non-ASCII character becomes '?', which no number contains.
    let transformed: Vec<char> = original
        .chars()
        .map(|c| {
            if c.is_ascii() {
                c
            } else if py_isspace(c) {
                ' '
            } else if let Some(d) = py_decimal(c) {
                char::from_digit(d, 10).unwrap_or('?')
            } else {
                '?'
            }
        })
        .collect();
    let start = transformed.iter().take_while(|c| ascii_space(**c)).count();
    let end = transformed.len()
        - transformed
            .iter()
            .rev()
            .take_while(|c| ascii_space(**c))
            .count();
    let mut body = if start < end {
        &transformed[start..end]
    } else {
        &[][..]
    };
    let mut negative = false;
    if let Some(&sign @ ('+' | '-')) = body.first() {
        negative = sign == '-';
        body = &body[1..];
    }
    // Digits, with single underscores between two digits.
    let mut digits: Vec<u32> = Vec::new();
    let mut previous_underscore = false;
    for (i, &c) in body.iter().enumerate() {
        if c == '_' {
            if i == 0 || previous_underscore {
                return Err(invalid_literal(original));
            }
            previous_underscore = true;
        } else if let Some(d) = c.to_digit(10) {
            digits.push(d);
            previous_underscore = false;
        } else {
            return Err(invalid_literal(original));
        }
    }
    if digits.is_empty() || previous_underscore {
        return Err(invalid_literal(original));
    }
    if digits.len() > MAX_STR_DIGITS {
        return Err(PyException {
            class: "ValueError",
            message: format!(
                "Exceeds the limit ({MAX_STR_DIGITS} digits) for integer string conversion: value has {} digits; use sys.set_int_max_str_digits() to increase the limit",
                digits.len()
            ),
        });
    }
    let mut magnitude: u128 = 0;
    let mut huge = false;
    for d in digits {
        match magnitude
            .checked_mul(10)
            .and_then(|m| m.checked_add(u128::from(d)))
        {
            Some(m) if m <= u128::from(u64::MAX) => magnitude = m,
            _ => {
                huge = true;
                break;
            }
        }
    }
    Ok(int_from_magnitude(negative, magnitude, huge))
}

fn int_from_magnitude(negative: bool, magnitude: u128, huge: bool) -> PyInt {
    if huge {
        return PyInt::Huge { negative };
    }
    if negative {
        match i64::try_from(-i128::try_from(magnitude).unwrap_or(i128::MAX)) {
            Ok(n) => PyInt::Fits(n),
            Err(_) => PyInt::Huge { negative },
        }
    } else {
        match i64::try_from(magnitude) {
            Ok(n) => PyInt::Fits(n),
            Err(_) => PyInt::Huge { negative },
        }
    }
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `int(x)` of the Python value `json.loads` gives for `value`: a bool is 0 or 1, a float is
/// truncated, a string is read with Python's grammar (whitespace, sign, underscores, any Unicode
/// decimal digits); `None`, a list and a dict raise `TypeError`.
pub fn py_int(value: &Value) -> Result<PyInt, PyException> {
    match value {
        Value::Bool(b) => Ok(PyInt::Fits(i64::from(*b))),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(PyInt::Fits(i))
            } else if n.is_u64() {
                Ok(PyInt::Huge { negative: false })
            } else {
                let truncated = n.as_f64().unwrap_or(0.0).trunc();
                // i64 spans -2^63 up to, not including, 2^63.
                if (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&truncated)
                {
                    #[allow(clippy::cast_possible_truncation)]
                    Ok(PyInt::Fits(truncated as i64))
                } else {
                    Ok(PyInt::Huge {
                        negative: truncated < 0.0,
                    })
                }
            }
        }
        Value::String(text) => int_from_str(text),
        other => Err(PyException {
            class: "TypeError",
            message: format!(
                "int() argument must be a string, a bytes-like object or a real number, not '{}'",
                type_name(other)
            ),
        }),
    }
}
