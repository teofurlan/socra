//! Port of `server/src/socra_server/domain/glossary.py`.
//!
//! The file read mirrors Python on Windows, where the recording was made: `Path` text is
//! normalized, `open()` errors are C-runtime errnos, and `json.loads` messages come from a small
//! parser written to give CPython 3.13's error texts.

use serde_json::{Map, Number, Value, json};

use super::pyrepr::py_repr;
use super::speech::{TERM_PHONEME_LANGUAGE, speech_language};
use super::structures::{py_iter, py_len, py_truthy, py_type_name, subscript_int, subscript_str};
use super::vocabulary::{is_word_char, py_strip};

const DEFAULT_TERMS: [(&str, &str); 9] = [
    ("README", "read me"),
    ("README.md", "read me dot em dee"),
    ("pull request", "pull request"),
    ("pull requests", "pull requests"),
    ("API", "A P I"),
    ("APIs", "A P Is"),
    ("ollama", "ollama"),
    ("c++", "C plus plus"),
    ("c#", "C sharp"),
];

/// The class name Python reports for a value that came across as JSON.
fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(map) => match map.keys().next().map(String::as_str) {
            Some("$tuple") => "tuple",
            Some("$set") => "set",
            Some("$bytes") => "bytes",
            Some("$int") => "int",
            Some("$num") => "float",
            _ => "dict",
        },
    }
}

/// `str(Path(text))` on the host platform: the recording is replayed with the path rules of
/// the system the port runs on, as Python would.
fn path_text(text: &str) -> String {
    if cfg!(windows) {
        windows_path_text(text)
    } else {
        posix_path_text(text)
    }
}

/// `ntpath.splitroot`: the drive, the root and the rest of a path that only uses `\`.
fn split_root(p: &str) -> (&str, &str, &str) {
    if let Some(after) = p.strip_prefix('\\') {
        if after.starts_with('\\') {
            // UNC (`\\server\share`) or device (`\\?\`) path.
            let unc = p
                .get(..8)
                .is_some_and(|head| head.eq_ignore_ascii_case("\\\\?\\UNC\\"));
            let start = if unc { 8 } else { 2 };
            let Some(first) = p[start..].find('\\').map(|at| at + start) else {
                return (p, "", "");
            };
            let Some(second) = p[first + 1..].find('\\').map(|at| at + first + 1) else {
                return (p, "", "");
            };
            return (&p[..second], &p[second..=second], &p[second + 1..]);
        }
        return ("", &p[..1], after);
    }
    let first = p.chars().next().map_or(0, char::len_utf8);
    if first > 0 && p[first..].starts_with(':') {
        let end = first + 1;
        return match p[end..].strip_prefix('\\') {
            Some(rest) => (&p[..end], &p[end..=end], rest),
            None => (&p[..end], "", &p[end..]),
        };
    }
    ("", "", p)
}

/// `str(PureWindowsPath(text))`.
fn windows_path_text(text: &str) -> String {
    let text = text.replace('/', "\\");
    let (drive, mut root, rest) = split_root(&text);
    if root.is_empty() && drive.starts_with('\\') && !drive.ends_with('\\') {
        // A bare `\\server\share` or `\\?\UNC\server\share` drive carries its own root.
        let parts: Vec<&str> = drive.split('\\').collect();
        if (parts.len() == 4 && !"?.".contains(parts[2])) || parts.len() == 6 {
            root = "\\";
        }
    }
    let body: Vec<&str> = rest
        .split('\\')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let shown = format!("{drive}{root}{}", body.join("\\"));
    if shown.is_empty() {
        ".".to_string()
    } else {
        shown
    }
}

/// `str(PurePosixPath(text))`: `/` separates, a backslash is an ordinary character, and exactly
/// two leading slashes are kept.
fn posix_path_text(text: &str) -> String {
    let root = if text.starts_with("//") && !text.starts_with("///") {
        "//"
    } else if text.starts_with('/') {
        "/"
    } else {
        ""
    };
    let body: Vec<&str> = text
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let shown = format!("{root}{}", body.join("/"));
    if shown.is_empty() {
        ".".to_string()
    } else {
        shown
    }
}

/// `str(OSError)` as the C runtime's `open()` raises it.
fn os_error(error: &std::io::Error, shown: &str) -> String {
    let (errno, message) = match error.raw_os_error() {
        Some(2 | 3 | 15 | 18 | 53 | 67 | 123 | 161 | 206) => (2, "No such file or directory"),
        Some(5 | 19 | 32 | 33 | 65 | 82) => (13, "Permission denied"),
        _ => (22, "Invalid argument"),
    };
    format!("[Errno {errno}] {message}: {}", py_repr(shown))
}

/// `UnicodeDecodeError` text for the first bad byte of a UTF-8 decode.
fn decode_error(bytes: &[u8], error: &std::str::Utf8Error) -> String {
    let start = error.valid_up_to();
    let len = error.error_len().unwrap_or(bytes.len() - start);
    let first = bytes[start];
    let reason = if error.error_len().is_none() {
        "unexpected end of data"
    } else if matches!(first, 0x80..=0xc1 | 0xf5..=0xff) {
        "invalid start byte"
    } else {
        "invalid continuation byte"
    };
    let which = if len == 1 {
        format!("byte 0x{first:02x} in position {start}")
    } else {
        format!("bytes in position {start}-{}", start + len - 1)
    };
    format!("'utf-8' codec can't decode {which}: {reason}")
}

type Failure = (&'static str, usize);
type Parsed = Result<(Value, usize), (String, usize)>;

fn skip_ws(s: &[char], mut i: usize) -> usize {
    while matches!(s.get(i), Some(' ' | '\t' | '\n' | '\r')) {
        i += 1;
    }
    i
}

fn hex4(s: &[char], at: usize) -> Option<u32> {
    let digits: String = s.get(at..at + 4)?.iter().collect();
    if digits.chars().all(|c| c.is_ascii_hexdigit()) {
        u32::from_str_radix(&digits, 16).ok()
    } else {
        None
    }
}

/// The body of a string whose opening quote is at `begin - 1`.
fn scan_string(s: &[char], begin: usize) -> Result<(String, usize), Failure> {
    let (mut out, mut i) = (String::new(), begin);
    loop {
        let Some(&c) = s.get(i) else {
            return Err(("Unterminated string starting at", begin - 1));
        };
        match c {
            '"' => return Ok((out, i + 1)),
            '\\' => {
                let Some(&e) = s.get(i + 1) else {
                    return Err(("Unterminated string starting at", begin - 1));
                };
                if e != 'u' {
                    out.push(match e {
                        '"' | '\\' | '/' => e,
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        _ => return Err(("Invalid \\escape", i)),
                    });
                    i += 2;
                    continue;
                }
                let end = i + 6;
                let Some(mut code) = hex4(s, i + 2).filter(|_| end < s.len()) else {
                    return Err(("Invalid \\uXXXX escape", i + 1));
                };
                i = end;
                if (0xd800..0xdc00).contains(&code)
                    && i + 6 < s.len()
                    && s[i] == '\\'
                    && s[i + 1] == 'u'
                {
                    let low = hex4(s, i + 2).ok_or(("Invalid \\uXXXX escape", i + 1))?;
                    if (0xdc00..0xe000).contains(&low) {
                        code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                        i += 6;
                    }
                }
                // A lone surrogate cannot live in a Rust String; it becomes U+FFFD.
                out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
            }
            c if c <= '\u{1f}' => return Err(("Invalid control character at", i)),
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
}

fn number(s: &[char], start: usize) -> Parsed {
    let digits = |from: usize| {
        (from..)
            .take_while(|&k| s.get(k).is_some_and(char::is_ascii_digit))
            .last()
            .map(|k| k + 1)
    };
    let mut j = start + usize::from(s.get(start) == Some(&'-'));
    j = match s.get(j) {
        Some('0') => j + 1,
        Some('1'..='9') => digits(j).unwrap_or(j + 1),
        _ => return Err(("Expecting value".into(), start)),
    };
    let mut float = false;
    if s.get(j) == Some(&'.')
        && let Some(k) = digits(j + 1)
    {
        (j, float) = (k, true);
    }
    if matches!(s.get(j), Some('e' | 'E')) {
        let sign = usize::from(matches!(s.get(j + 1), Some('+' | '-')));
        if let Some(k) = digits(j + 1 + sign) {
            (j, float) = (k, true);
        }
    }
    let text: String = s[start..j].iter().collect();
    let parsed = if float {
        None
    } else {
        text.parse::<i64>().ok().map(Value::from)
    };
    // NaN and infinities cannot be JSON numbers here; every use of them fails alike.
    let value = parsed.or_else(|| {
        text.parse::<f64>()
            .ok()
            .and_then(Number::from_f64)
            .map(Value::Number)
    });
    Ok((value.unwrap_or(Value::Null), j))
}

/// How deep CPython 3.14's C scanner nests before its stack guard trips, measured with the
/// recorded interpreter: past these depths `json.loads` raises a `RecursionError`.
const MAX_ARRAY_DEPTH: usize = 11335;
const MAX_OBJECT_DEPTH: usize = 9591;

/// Position of an error whose text carries no `line .. column ..` suffix.
const NO_POSITION: usize = usize::MAX;

/// The `RecursionError` text of `json.loads` on input nested too deeply.
fn stack_overflow(kind: &str) -> String {
    format!("Stack overflow (used 1952 kB) while decoding a JSON {kind} from a unicode string")
}

fn scan_value(s: &[char], i: usize, depth: usize) -> Parsed {
    let starts = |word: &str| {
        word.chars()
            .enumerate()
            .all(|(k, w)| s.get(i + k) == Some(&w))
    };
    let fail = |message: &str, at| Err((message.to_string(), at));
    match s.get(i) {
        Some('"') => scan_string(s, i + 1)
            .map(|(t, e)| (Value::String(t), e))
            .map_err(|(m, p)| (m.into(), p)),
        Some('{') => scan_object(s, i + 1, depth + 1),
        Some('[') => scan_array(s, i + 1, depth + 1),
        Some('n') if starts("null") => Ok((Value::Null, i + 4)),
        Some('t') if starts("true") => Ok((Value::Bool(true), i + 4)),
        Some('f') if starts("false") => Ok((Value::Bool(false), i + 5)),
        Some('N') if starts("NaN") => Ok((Value::Null, i + 3)),
        Some('I') if starts("Infinity") => Ok((Value::Null, i + 8)),
        Some('-') if starts("-Infinity") => Ok((Value::Null, i + 9)),
        Some(_) => number(s, i),
        None => fail("Expecting value", i),
    }
}

fn scan_object(s: &[char], mut i: usize, depth: usize) -> Parsed {
    if depth > MAX_OBJECT_DEPTH {
        return Err((stack_overflow("object"), NO_POSITION));
    }
    let fail = |message: &str, at| Err((message.to_string(), at));
    let mut map = Map::new();
    i = skip_ws(s, i);
    if s.get(i) == Some(&'}') {
        return Ok((Value::Object(map), i + 1));
    }
    loop {
        if s.get(i) != Some(&'"') {
            return fail("Expecting property name enclosed in double quotes", i);
        }
        let (key, next) = scan_string(s, i + 1).map_err(|(m, p)| (m.to_string(), p))?;
        i = skip_ws(s, next);
        if s.get(i) != Some(&':') {
            return fail("Expecting ':' delimiter", i);
        }
        let (value, next) = scan_value(s, skip_ws(s, i + 1), depth)?;
        map.insert(key, value);
        i = skip_ws(s, next);
        match s.get(i) {
            Some('}') => return Ok((Value::Object(map), i + 1)),
            Some(',') => {}
            _ => return fail("Expecting ',' delimiter", i),
        }
        let comma = i;
        i = skip_ws(s, i + 1);
        if s.get(i) == Some(&'}') {
            return fail("Illegal trailing comma before end of object", comma);
        }
    }
}

fn scan_array(s: &[char], mut i: usize, depth: usize) -> Parsed {
    if depth > MAX_ARRAY_DEPTH {
        return Err((stack_overflow("array"), NO_POSITION));
    }
    let fail = |message: &str, at| Err((message.to_string(), at));
    let mut items = Vec::new();
    i = skip_ws(s, i);
    if s.get(i) == Some(&']') {
        return Ok((Value::Array(items), i + 1));
    }
    loop {
        let (value, next) = scan_value(s, i, depth)?;
        items.push(value);
        i = skip_ws(s, next);
        match s.get(i) {
            Some(']') => return Ok((Value::Array(items), i + 1)),
            Some(',') => {}
            _ => return fail("Expecting ',' delimiter", i),
        }
        let comma = i;
        i = skip_ws(s, i + 1);
        if s.get(i) == Some(&']') {
            return fail("Illegal trailing comma before end of array", comma);
        }
    }
}

/// `json.loads`, with its error text.
fn json_loads(text: &str) -> Result<Value, String> {
    let s: Vec<char> = text.chars().collect();
    let located = |message: &str, pos: usize| {
        let line = s[..pos].iter().filter(|&&c| c == '\n').count() + 1;
        let column = s[..pos]
            .iter()
            .rposition(|&c| c == '\n')
            .map_or(pos + 1, |n| pos - n);
        format!("{message}: line {line} column {column} (char {pos})")
    };
    if s.first() == Some(&'\u{feff}') {
        return Err(located("Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
    }
    let (value, end) = scan_value(&s, skip_ws(&s, 0), 0)
        .map_err(|(m, p)| if p == NO_POSITION { m } else { located(&m, p) })?;
    match skip_ws(&s, end) {
        n if n == s.len() => Ok(value),
        n => Err(located("Extra data", n)),
    }
}

/// `Path.read_text(encoding="utf-8")` and `json.loads`.
fn read_json(shown: &str) -> Result<Value, String> {
    let bytes = std::fs::read(shown).map_err(|e| os_error(&e, shown))?;
    let text = std::str::from_utf8(&bytes).map_err(|e| decode_error(&bytes, &e))?;
    json_loads(&text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn is_one(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() == Some(1.0),
        _ => false,
    }
}

/// Port of `load_glossary`: the terms file, or the built-in defaults when there is none.
pub fn load_glossary(path: Option<Value>) -> Result<Value, String> {
    let defaults = || {
        Value::Object(
            DEFAULT_TERMS
                .iter()
                .map(|&(k, v)| (k.to_string(), json!(v)))
                .collect(),
        )
    };
    let text = match &path {
        None | Some(Value::Null) => return Ok(defaults()),
        Some(Value::String(text)) => text,
        Some(Value::Object(map)) if map.len() == 1 && map.contains_key("$undefined") => {
            return Ok(defaults());
        }
        Some(Value::Object(map))
            if map.len() == 1 && map.get("$path").is_some_and(Value::is_string) =>
        {
            map["$path"].as_str().unwrap_or_default()
        }
        Some(other) => {
            return Err(format!(
                "TypeError: argument should be a str or an os.PathLike object where __fspath__ returns a str, not '{}'",
                type_name(other)
            ));
        }
    };
    let shown = path_text(text);
    if !std::path::Path::new(&shown).exists() {
        return Ok(defaults());
    }
    // The scanner nests one Rust call per JSON level, up to the depth CPython allows; run it on
    // a thread with room for that, so no input can overflow the caller's stack.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(PARSE_STACK_BYTES)
            .spawn_scoped(scope, || load_file(&shown))
            .map_err(|e| format!("RuntimeError: can't start new thread: {e}"))?
            .join()
            .map_err(|_| "RuntimeError: glossary reader panicked".to_string())?
    })
}

/// Stack for the scanner thread: far above the deepest nesting `MAX_*_DEPTH` allows.
const PARSE_STACK_BYTES: usize = 256 * 1024 * 1024;

/// The rest of `load_glossary` once the file exists: read, parse and check it.
fn load_file(shown: &str) -> Result<Value, String> {
    let wrap = |reason: &str| format!("ValueError: Failed to read glossary from {shown}: {reason}");
    let data = read_json(shown).map_err(|e| wrap(&e))?;
    let invalid = |m: &str| Err(format!("ValueError: {m}"));
    let Value::Object(data) = data else {
        return invalid("Glossary file must contain a JSON object");
    };
    let Some(Value::Object(terms)) = data.get("terms").filter(|_| is_one(data.get("version")))
    else {
        return invalid("Glossary must have version: 1 and a 'terms' dictionary");
    };
    for (term, spoken) in terms {
        if py_strip(term).is_empty() {
            return invalid("Glossary term must be a non-empty string");
        }
        if !spoken.as_str().is_some_and(|s| !py_strip(s).is_empty()) {
            return invalid(&format!(
                "Spoken text for term '{term}' must be a non-empty string"
            ));
        }
    }
    Ok(Value::Object(terms.clone()))
}

/// `char` after `re.IGNORECASE` folding: the simple lowercase, plus the equivalences `re` adds.
fn fold(c: char) -> char {
    const GROUPS: [&[u32]; 24] = [
        &[0x69, 0x131],
        &[0x73, 0x17f],
        &[0xb5, 0x3bc],
        &[0x345, 0x3b9, 0x1fbe],
        &[0x390, 0x1fd3],
        &[0x3b0, 0x1fe3],
        &[0x3b2, 0x3d0],
        &[0x3b5, 0x3f5],
        &[0x3b8, 0x3d1],
        &[0x3ba, 0x3f0],
        &[0x3c0, 0x3d6],
        &[0x3c1, 0x3f1],
        &[0x3c2, 0x3c3],
        &[0x3c6, 0x3d5],
        &[0x432, 0x1c80],
        &[0x434, 0x1c81],
        &[0x43e, 0x1c82],
        &[0x441, 0x1c83],
        &[0x442, 0x1c84, 0x1c85],
        &[0x44a, 0x1c86],
        &[0x463, 0x1c87],
        &[0x1c88, 0xa64b],
        &[0x1e61, 0x1e9b],
        &[0xfb05, 0xfb06],
    ];
    let lower = c.to_lowercase().next().unwrap_or(c);
    GROUPS
        .iter()
        .find(|g| g.contains(&(lower as u32)))
        .and_then(|g| char::from_u32(g[0]))
        .unwrap_or(lower)
}

/// One alternative of the original's pattern: a term, with `(?<!\w)` / `(?!\w)` guards.
struct Alternative {
    chars: Vec<char>,
    guard_before: bool,
    guard_after: bool,
}

impl Alternative {
    fn matches_at(&self, text: &[char], at: usize) -> bool {
        let end = at + self.chars.len();
        end <= text.len()
            && !(self.guard_before && at > 0 && is_word_char(text[at - 1]))
            && !(self.guard_after && text.get(end).is_some_and(|&c| is_word_char(c)))
            && self
                .chars
                .iter()
                .zip(&text[at..end])
                .all(|(&p, &c)| fold(p) == fold(c))
    }
}

/// The error Python raises for a term that is not a `str` (one `terms` item such as a list):
/// `term[0]` and `term[-1]` are read and asked `isalnum()` before `re.escape` refuses the term.
fn non_text_term_error(term: &Value) -> String {
    let isalnum = |letter: &Value| match letter {
        Value::String(_) => None,
        other => Some(format!(
            "AttributeError: '{}' object has no attribute 'isalnum'",
            py_type_name(other)
        )),
    };
    let first = match subscript_int(term, 0) {
        Ok(first) => first,
        Err(error) => return error,
    };
    if let Some(error) = isalnum(&first) {
        return error;
    }
    // INFALLIBLE: `term[0]` succeeded, so the term is a non-empty sequence.
    let last = py_iter(term)
        .ok()
        .and_then(|items| items.last().cloned())
        .unwrap_or(first);
    if let Some(error) = isalnum(&last) {
        return error;
    }
    format!(
        "TypeError: decoding to str: need a bytes-like object, {} found",
        py_type_name(term)
    )
}

/// Port of `speech_segments`: stretches in the speech language and glossary matches (longest
/// term first). `terms` is any value, as in the original: odd shapes raise its errors.
pub fn speech_segments(text: String, terms: Value) -> Result<Vec<Value>, String> {
    if text.is_empty() {
        return Ok(vec![]);
    }
    let plain = |chars: &[char]| json!({"text": chars.iter().collect::<String>(), "language": speech_language()});
    let chars: Vec<char> = text.chars().collect();
    if !py_truthy(&terms) {
        return Ok(vec![plain(&chars)]);
    }
    // `sorted(terms, key=len, reverse=True)`: every key is computed before any comparison.
    let items = py_iter(&terms)?;
    let mut keyed = Vec::with_capacity(items.len());
    for item in items {
        keyed.push((py_len(&item)?, item));
    }
    keyed.sort_by_key(|(len, _)| std::cmp::Reverse(*len));
    let ordered: Vec<Value> = keyed.into_iter().map(|(_, item)| item).collect();
    let mut alternatives = Vec::new();
    for item in &ordered {
        let Value::String(term) = item else {
            return Err(non_text_term_error(item));
        };
        let chars: Vec<char> = term.chars().collect();
        let (Some(&first), Some(&last)) = (chars.first(), chars.last()) else {
            return Err("IndexError: string index out of range".to_string());
        };
        alternatives.push(Alternative {
            guard_before: is_word_char(first),
            guard_after: is_word_char(last),
            chars,
        });
    }
    let mut spoken_by_lower: Map<String, Value> = Map::new();
    for item in &ordered {
        let term = item.as_str().unwrap_or_default();
        let spoken = subscript_str(&terms, term)?.clone();
        spoken_by_lower.entry(term.to_lowercase()).or_insert(spoken);
    }

    let (mut segments, mut last, mut i) = (Vec::new(), 0, 0);
    while i < chars.len() {
        let Some(alt) = alternatives.iter().find(|a| a.matches_at(&chars, i)) else {
            i += 1;
            continue;
        };
        let end = i + alt.chars.len();
        if i > last {
            segments.push(plain(&chars[last..i]));
        }
        let written: String = chars[i..end].iter().collect();
        let spoken = spoken_by_lower
            .get(&written.to_lowercase())
            .cloned()
            .unwrap_or_else(|| json!(written));
        segments
            .push(json!({"text": written, "spoken": spoken, "language": TERM_PHONEME_LANGUAGE}));
        (last, i) = (end, end);
    }
    if last < chars.len() {
        segments.push(plain(&chars[last..]));
    }
    Ok(segments)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segments(text: &str, terms: Value) -> Vec<Value> {
        speech_segments(text.to_string(), terms).unwrap()
    }

    #[test]
    fn defaults_when_there_is_no_file() {
        assert_eq!(load_glossary(None).unwrap()["API"], "A P I");
        assert_eq!(
            load_glossary(Some(json!("no/such/terms.json"))).unwrap()["c#"],
            "C sharp"
        );
        assert_eq!(
            load_glossary(Some(json!([1]))).unwrap_err(),
            "TypeError: argument should be a str or an os.PathLike object where __fspath__ returns a str, not 'list'"
        );
    }

    #[test]
    fn json_errors_read_like_pythons() {
        let msg = |t: &str| json_loads(t).unwrap_err();
        assert_eq!(msg(""), "Expecting value: line 1 column 1 (char 0)");
        assert_eq!(
            msg("{\"a\":1,}"),
            "Illegal trailing comma before end of object: line 1 column 7 (char 6)"
        );
        assert_eq!(
            msg("[1 2]"),
            "Expecting ',' delimiter: line 1 column 4 (char 3)"
        );
        assert_eq!(
            msg("\"a\\u12\""),
            "Invalid \\uXXXX escape: line 1 column 4 (char 3)"
        );
        assert_eq!(
            msg("{\"a\":1,\n  \"b\"}"),
            "Expecting ':' delimiter: line 2 column 6 (char 13)"
        );
        assert_eq!(msg("01"), "Extra data: line 1 column 2 (char 1)");
        assert_eq!(
            json_loads("{\"a\": [1, 2.5e1, \"\\ud83d\\ude00\"]}").unwrap()["a"][2],
            "😀"
        );
    }

    #[test]
    fn utf8_errors_read_like_pythons() {
        let bytes = std::hint::black_box([b'a', 0xff]);
        let error = std::str::from_utf8(&bytes).unwrap_err();
        assert_eq!(
            decode_error(&bytes, &error),
            "'utf-8' codec can't decode byte 0xff in position 1: invalid start byte"
        );
    }

    #[test]
    fn terms_split_the_text_longest_first() {
        let terms = json!({"API": "A P I", "pull request": "pull request", "pull requests": "pull requests"});
        let out = segments("Abre las pull requests y la api.", terms);
        let texts: Vec<&str> = out.iter().map(|s| s["text"].as_str().unwrap()).collect();
        assert_eq!(texts, ["Abre las ", "pull requests", " y la ", "api", "."]);
        assert_eq!(out[3]["spoken"], "A P I");
        assert_eq!(out[3]["language"], "en-us");
    }

    #[test]
    fn terms_match_only_at_word_boundaries() {
        let out = segments("rapid capital", json!({"api": "A P I", "cap": "cap"}));
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn odd_terms_raise_the_originals_errors() {
        let err = |terms: Value| speech_segments("x".into(), terms).unwrap_err();
        assert_eq!(err(json!(true)), "TypeError: 'bool' object is not iterable");
        assert_eq!(
            err(json!(["a", 1])),
            "TypeError: object of type 'int' has no len()"
        );
        assert_eq!(
            err(json!({"": "a"})),
            "IndexError: string index out of range"
        );
        assert_eq!(
            err(json!("x")),
            "TypeError: string indices must be integers, not 'str'"
        );
        assert!(
            speech_segments(String::new(), json!(true))
                .unwrap()
                .is_empty()
        );
    }

    fn load_text(name: &str, text: &str) -> Result<Value, String> {
        let path =
            std::env::temp_dir().join(format!("domain-rs-{}-{name}.json", std::process::id()));
        std::fs::write(&path, text).unwrap();
        let loaded = load_glossary(Some(json!(path.to_string_lossy())));
        std::fs::remove_file(&path).unwrap();
        loaded
    }

    #[test]
    fn deeply_nested_json_is_a_recursion_error_not_a_crash() {
        let error = load_text("deep-array", &"[".repeat(200_000)).unwrap_err();
        assert!(
            error.starts_with("ValueError: Failed to read glossary from "),
            "{error}"
        );
        assert!(
            error.ends_with(
                ": Stack overflow (used 1952 kB) while decoding a JSON array from a unicode string"
            ),
            "{error}"
        );
        let error = load_text("deep-object", &"{\"a\":".repeat(200_000)).unwrap_err();
        assert!(
            error.ends_with(
                ": Stack overflow (used 1952 kB) while decoding a JSON object from a unicode string"
            ),
            "{error}"
        );
        let nested = format!("{}{}", "[".repeat(11_000), "]".repeat(11_000));
        assert_eq!(
            load_text("nested", &nested).unwrap_err(),
            "ValueError: Glossary file must contain a JSON object"
        );
    }

    #[test]
    fn posix_paths_keep_backslashes_and_two_leading_slashes() {
        assert_eq!(posix_path_text("a\\b/./c//d/"), "a\\b/c/d");
        assert_eq!(posix_path_text("//server/share/x"), "//server/share/x");
        assert_eq!(posix_path_text("///x"), "/x");
        assert_eq!(posix_path_text(""), ".");
    }

    #[test]
    fn windows_paths_keep_unc_roots() {
        assert_eq!(
            windows_path_text("//server/share/x"),
            "\\\\server\\share\\x"
        );
        assert_eq!(
            windows_path_text("\\\\server\\share\\x"),
            "\\\\server\\share\\x"
        );
        assert_eq!(windows_path_text("//server/share"), "\\\\server\\share\\");
        assert_eq!(windows_path_text("C:/a/./b//c"), "C:\\a\\b\\c");
        assert_eq!(windows_path_text("/a/b"), "\\a\\b");
        assert_eq!(windows_path_text("x:"), "x:");
        assert_eq!(windows_path_text(""), ".");
    }
}
