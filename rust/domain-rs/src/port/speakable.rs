//! Port of `server/src/socra_server/domain/speakable.py`.
//!
//! Python's `re` is Unicode-aware for `str` patterns: `\w` is a letter, a number or `_`
//! (marks are not word characters), `\d` is category Nd and `\s` also covers U+001C to
//! U+001F. The patterns below spell those classes out so `fancy-regex` agrees with them.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use fancy_regex::{Captures, Regex, RegexBuilder};
use serde_json::Value;

use super::sentences::{py_isdigit, py_isspace};

/// Python's `\w` inside a character class.
const W: &str = r"\p{L}\p{N}_";
/// Python's `\s` inside a character class.
const S: &str = r"\s\x1c-\x1f";
const URL_TRAILING: [char; 8] = ['.', ',', ';', ':', '!', '?', ')', ']'];
const SECOND_LEVEL: [&str; 7] = ["ac", "co", "com", "edu", "gov", "net", "org"];

struct Patterns {
    fenced_code: Regex,
    inline_code: Regex,
    link: Regex,
    line_marker: Regex,
    emphasis: Vec<Regex>,
    url: Regex,
    bare_url: Regex,
    number: Regex,
    breadcrumb_separator: Regex,
    breadcrumb: Regex,
    path: Regex,
    extension: Regex,
    dotted_name: Regex,
    commit_hash: Regex,
}

fn compile(pattern: &str) -> Result<Regex, String> {
    RegexBuilder::new(pattern)
        .backtrack_limit(usize::MAX)
        .build()
        .map_err(|e| format!("RuntimeError: cannot build pattern {pattern}: {e}"))
}

fn build_patterns() -> Result<Patterns, String> {
    let emphasis = [r"\*\*", r"\*", "_"]
        .iter()
        .map(|m| {
            compile(&format!(
                r"(?<![{W}]){m}(?![{S}*_])(.+?)(?<![{S}*_]){m}(?![{W}])"
            ))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Patterns {
        fenced_code: compile(r"(?s)(```|~~~).*?(?:\1|\z)")?,
        inline_code: compile(r"`([^`]*)`")?,
        link: compile(r"\[([^\]]*)\]\([^)]*\)")?,
        line_marker: compile(&format!(
            r"(?m)^[{S}]*(?:(?:#{{1,6}}|[-*+]|\p{{Nd}}{{1,3}}[.)])[{S}]+|>[{S}]?)+"
        ))?,
        emphasis,
        // Only the scheme and `www` ignore case: `(?i)` would also fold the `\p{{L}}` of the
        // lookbehind class (adding U+0345), which Python's `\w` does not do under IGNORECASE.
        url: compile(&format!(
            r"<?(?<![{W}@./])(?i:https?://|www\.)(?P<host>[^{S}/<>?#]+)[^{S}<>]*>?"
        ))?,
        bare_url: compile(&format!(
            r"(?<![{W}@./\\-])(?P<host>(?:[a-z0-9-]+\.)+(?:com|org|net|io|dev|app|ai|edu|gov|info|me|sh|xyz|co|uk|ar|es|mx|cl|uy|br|de|fr|it))/[^{S}<>]*"
        ))?,
        number: compile(r"^[\p{Nd}.]+\z")?,
        breadcrumb_separator: compile(r"[ \t]*[>›»→][ \t]*")?,
        breadcrumb: compile(&format!(
            r"(?<![{W}@./\\>›»→-])[{W}][{W}@+.-]*(?:[ \t]*[>›»→][ \t]*[{W}@+.-]+)+(?![{W}@+.\\/-])"
        ))?,
        path: compile(&format!(
            r"(?<![{W}@./\\:-])(?P<root>[A-Za-z]:[\\/]|~[\\/]|\.{{1,2}}[\\/]|[\\/])?[{W}@+.-]*(?:[\\/][{W}@+.-]*)*"
        ))?,
        extension: compile(r"(?:^|[^.])\.[A-Za-z][A-Za-z0-9]{0,9}$")?,
        dotted_name: compile(r"[^.]\.[A-Za-z]{1,10}$")?,
        commit_hash: compile(&format!(
            r"[ \t]?(?<![{W}./#-])(\()?(?![0-9]+e[0-9]+(?![{W}/-]))(?=[0-9a-f]{{0,39}}[0-9])(?=[0-9a-f]{{0,39}}[a-f])[0-9a-f]{{7,40}}(?(1)\))(?![{W}/-])"
        ))?,
    })
}

static PATTERNS: LazyLock<Result<Patterns, String>> = LazyLock::new(build_patterns);

fn patterns() -> Result<&'static Patterns, String> {
    PATTERNS.as_ref().map_err(Clone::clone)
}

fn regex_error(error: fancy_regex::Error) -> String {
    format!("RuntimeError: {error}")
}

/// `pattern.sub(function, text)`.
fn sub(
    re: &Regex,
    text: &str,
    mut replace: impl FnMut(&Captures<'_>) -> Result<String, String>,
) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in re.captures_iter(text) {
        let caps = caps.map_err(regex_error)?;
        let Some(whole) = caps.get(0) else { continue };
        out.push_str(&text[last..whole.start()]);
        out.push_str(&replace(&caps)?);
        last = whole.end();
    }
    out.push_str(&text[last..]);
    Ok(out)
}

fn group_one(caps: &Captures<'_>) -> String {
    caps.get(1).map_or("", |m| m.as_str()).to_owned()
}

fn matches(re: &Regex, text: &str) -> Result<bool, String> {
    re.is_match(text).map_err(regex_error)
}

// ---- spoken paths ----

/// Port of the frozen dataclass `_Path`.
#[derive(Debug, Clone)]
struct PathInfo {
    /// Folders, then the file (or last folder) as written.
    segments: Vec<String>,
    /// What speech says when no other path clashes.
    name: String,
    /// Dots after the path that end the sentence.
    trailing: String,
}

/// One value of `SpokenPaths._by_name`: a set of paths, or (only when the caller built the
/// object with something else in there) the Python type name of that value.
#[derive(Debug, Clone)]
enum Entry {
    Paths(BTreeSet<Vec<String>>),
    /// The Python type name and the value as it arrived, kept so it is written back unchanged.
    Other(String, Value),
}

/// Port of the dataclass `SpokenPaths`: the file paths one reply has mentioned, grouped by the
/// name speech uses.
#[derive(Debug, Clone)]
pub struct SpokenPaths {
    /// `_by_name` in insertion order; `Err` holds the type name and value when the attribute is
    /// not a dict.
    by_name: Result<Vec<(String, Entry)>, (String, Value)>,
}

impl Default for SpokenPaths {
    fn default() -> Self {
        Self {
            by_name: Ok(Vec::new()),
        }
    }
}

impl SpokenPaths {
    pub fn new() -> Self {
        Self::default()
    }

    fn add(&mut self, path: &PathInfo) -> Result<(), String> {
        let by_name = self.by_name.as_mut().map_err(|(type_name, _)| {
            format!("AttributeError: '{type_name}' object has no attribute 'setdefault'")
        })?;
        let index = match by_name.iter().position(|(name, _)| *name == path.name) {
            Some(index) => index,
            None => {
                by_name.push((path.name.clone(), Entry::Paths(BTreeSet::new())));
                by_name.len() - 1
            }
        };
        match &mut by_name[index].1 {
            Entry::Paths(set) => {
                set.insert(path.segments.clone());
                Ok(())
            }
            Entry::Other(type_name, _) => Err(format!(
                "AttributeError: '{type_name}' object has no attribute 'add'"
            )),
        }
    }

    fn spoken(&self, path: &PathInfo) -> Result<String, String> {
        let by_name = self.by_name.as_ref().map_err(|(type_name, _)| {
            format!("AttributeError: '{type_name}' object has no attribute 'get'")
        })?;
        let seen = match by_name
            .iter()
            .find(|(name, _)| *name == path.name)
            .map(|(_, e)| e)
        {
            None => return Ok(path.name.clone()),
            Some(Entry::Paths(set)) => set,
            Some(Entry::Other(type_name, _)) => {
                return Err(format!(
                    "TypeError: unsupported operand type(s) for -: '{type_name}' and 'set'"
                ));
            }
        };
        let others: Vec<&Vec<String>> = seen.iter().filter(|o| **o != path.segments).collect();
        if others.is_empty() {
            return Ok(path.name.clone());
        }
        let last = path.segments.last().map_or("", String::as_str);
        let same_file: Vec<&&Vec<String>> = others
            .iter()
            .filter(|o| o.last().map(String::as_str) == Some(last))
            .collect();
        if same_file.is_empty() {
            return Ok(last.trim_start_matches('.').to_owned());
        }
        let folders = &path.segments[..path.segments.len().saturating_sub(1)];
        let mut depth = 1;
        while depth < folders.len()
            && same_file.iter().any(|other| {
                let n = other.len();
                let lo = n.saturating_sub(depth + 1);
                let hi = n.saturating_sub(1);
                other[lo..hi.max(lo)] == folders[folders.len() - depth..]
            })
        {
            depth += 1;
        }
        let mut words: Vec<&str> = folders[folders.len().saturating_sub(depth)..]
            .iter()
            .map(String::as_str)
            .collect();
        words.push(&path.name);
        Ok(words.join(" "))
    }
}

/// The class name in an object marker: the live conversion writes `"$object": "Name"`, the
/// recording writes `"$object": {"$module": ..., "name": "Name"}`.
fn object_class_name(class: &Value) -> Option<&str> {
    class
        .as_str()
        .or_else(|| class.get("name").and_then(Value::as_str))
}

/// The Python type name of a JSON-encoded recorded value, and whether it has an `add` method.
fn python_type(value: &Value) -> (String, bool) {
    let plain = |name: &str| (name.to_owned(), false);
    match value {
        Value::Null => plain("NoneType"),
        Value::Bool(_) => plain("bool"),
        Value::Number(n) if n.is_f64() => plain("float"),
        Value::Number(_) => plain("int"),
        Value::String(_) => plain("str"),
        Value::Array(_) => plain("list"),
        Value::Object(o) => {
            if o.contains_key("attrs")
                && let Some(name) = o.get("$object").and_then(object_class_name)
            {
                return plain(name);
            }
            if o.len() == 1 {
                match o.keys().next().map(String::as_str) {
                    Some("$set") => return ("set".to_owned(), true),
                    Some("$tuple") => return plain("tuple"),
                    Some("$bytes") => return plain("bytes"),
                    Some("$dict") => return plain("dict"),
                    Some("$int") => return plain("int"),
                    Some("$num" | "$float") => return plain("float"),
                    Some(other) if other.starts_with('$') => return plain(&other[1..]),
                    _ => {}
                }
            }
            plain("dict")
        }
    }
}

/// The `paths` argument as the original sees it.
enum PathsArg {
    Real(SpokenPaths),
    /// Any other object: it has no `add` (or, for a set, no `spoken`).
    Foreign {
        type_name: String,
        has_add: bool,
    },
}

fn read_entry(value: &Value) -> Result<Entry, String> {
    let (type_name, is_set) = python_type(value);
    if !is_set {
        return Ok(Entry::Other(type_name, value.clone()));
    }
    let items = value.get("$set").and_then(Value::as_array);
    let mut set = BTreeSet::new();
    for item in items.into_iter().flatten() {
        let parts = item.get("$tuple").and_then(Value::as_array);
        let segments: Option<Vec<String>> = parts
            .map(|p| {
                p.iter()
                    .map(|s| s.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            })
            .unwrap_or(None);
        set.insert(segments.ok_or_else(|| "ValueError: unsupported SpokenPaths state".to_owned())?);
    }
    Ok(Entry::Paths(set))
}

impl SpokenPaths {
    /// `_by_name` as the recorder writes it: sets of tuples under each name.
    fn by_name_value(&self) -> Value {
        match &self.by_name {
            Err((_, original)) => original.clone(),
            Ok(entries) => Value::Object(
                entries
                    .iter()
                    .map(|(name, entry)| {
                        let value = match entry {
                            Entry::Other(_, original) => original.clone(),
                            Entry::Paths(set) => serde_json::json!({
                                "$set": set
                                    .iter()
                                    .map(|segments| serde_json::json!({"$tuple": segments}))
                                    .collect::<Vec<_>>()
                            }),
                        };
                        (name.clone(), value)
                    })
                    .collect(),
            ),
        }
    }
}

impl PathsArg {
    fn from_value(paths: Option<&Value>) -> Result<Self, String> {
        let default = || Ok(Self::Real(SpokenPaths::new()));
        let Some(value) = paths else { return default() };
        if value.is_null()
            || value
                .get("$undefined")
                .is_some_and(|v| *v == Value::Bool(true))
        {
            return default();
        }
        if let Value::Object(o) = value
            && o.contains_key("attrs")
            && let Some(class) = o.get("$object")
        {
            let is_spoken_paths = object_class_name(class) == Some("SpokenPaths")
                && class
                    .get("$module")
                    .and_then(Value::as_str)
                    .is_none_or(|m| m == "socra_server.domain.speakable");
            if is_spoken_paths {
                let by_name = match o.get("attrs").and_then(|a| a.get("_by_name")) {
                    None => Ok(Vec::new()),
                    Some(Value::Object(map)) if !map.keys().any(|k| k.starts_with('$')) => Ok(map
                        .iter()
                        .map(|(k, v)| read_entry(v).map(|e| (k.clone(), e)))
                        .collect::<Result<Vec<_>, _>>()?),
                    Some(other) => {
                        let (type_name, _) = python_type(other);
                        if type_name == "dict" {
                            return Err("ValueError: unsupported SpokenPaths state".to_owned());
                        }
                        Err((type_name, other.clone()))
                    }
                };
                return Ok(Self::Real(SpokenPaths { by_name }));
            }
        }
        let (type_name, has_add) = python_type(value);
        Ok(Self::Foreign { type_name, has_add })
    }

    fn add(&mut self, path: &PathInfo) -> Result<(), String> {
        match self {
            Self::Real(real) => real.add(path),
            Self::Foreign { has_add: true, .. } => Ok(()),
            Self::Foreign { type_name, .. } => Err(format!(
                "AttributeError: '{type_name}' object has no attribute 'add'"
            )),
        }
    }

    fn spoken(&self, path: &PathInfo) -> Result<String, String> {
        match self {
            Self::Real(real) => real.spoken(path),
            Self::Foreign { type_name, .. } => Err(format!(
                "AttributeError: '{type_name}' object has no attribute 'spoken'"
            )),
        }
    }
}

// ---- the steps of `speakable_text` ----

/// Port of `speakable_text` (`server/src/socra_server/domain/speakable.py:103`).
///
/// `paths` defaults to `None` in the source.
pub fn speakable_text(
    markdown: String,
    paths: &mut Option<serde_json::Value>,
) -> Result<String, String> {
    let mut arg = PathsArg::from_value(paths.as_ref())?;
    let result = speak(&markdown, &mut arg);
    // Python mutates the `SpokenPaths` it is given, also when a later step raises.
    if let (PathsArg::Real(real), Some(Value::Object(object))) = (&arg, paths.as_mut())
        && let Some(Value::Object(attrs)) = object.get_mut("attrs")
    {
        attrs.insert("_by_name".to_owned(), real.by_name_value());
    }
    result
}

fn speak(markdown: &str, paths: &mut PathsArg) -> Result<String, String> {
    let p = patterns()?;
    let mut text = sub(&p.fenced_code, markdown, |_| Ok(" ".to_owned()))?;
    text = sub(&p.inline_code, &text, |c| Ok(group_one(c)))?;
    text = sub(&p.link, &text, |c| Ok(group_one(c)))?;
    text = sub(&p.line_marker, &text, |_| Ok(String::new()))?;
    for pattern in &p.emphasis {
        text = sub(pattern, &text, |c| Ok(group_one(c)))?;
    }
    text = sub(&p.url, &text, |c| Ok(spoken_url(c)))?;
    text = sub(&p.bare_url, &text, |c| Ok(spoken_url(c)))?;
    text = sub(&p.breadcrumb, &text, |c| breadcrumb_as_path(p, c))?;
    text = speak_paths(p, &text, paths)?;
    text = sub(&p.commit_hash, &text, |_| Ok(String::new()))?;
    Ok(text
        .split(py_isspace)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" "))
}

/// `_breadcrumb_as_path`: a breadcrumb that ends in a file (`src > components > App.tsx`) is
/// read as that file's path.
fn breadcrumb_as_path(p: &Patterns, caps: &Captures<'_>) -> Result<String, String> {
    let whole = caps.get(0).map_or("", |m| m.as_str());
    let trail = whole.trim_end_matches('.'); // dots after it end the sentence
    let mut segments = Vec::new();
    let mut from = 0;
    for separator in p.breadcrumb_separator.find_iter(trail) {
        let separator = separator.map_err(regex_error)?;
        segments.push(&trail[from..separator.start()]);
        from = separator.end();
    }
    segments.push(&trail[from..]);
    // Fewer than three names is more likely prose (a > b.py); a number in the trail is a
    // comparison.
    if segments.len() < 3 {
        return Ok(whole.to_owned());
    }
    for name in &segments[..segments.len() - 1] {
        if matches(&p.number, name)? {
            return Ok(whole.to_owned());
        }
    }
    let file = segments.last().copied().unwrap_or("");
    if !matches(&p.extension, file)? {
        return Ok(whole.to_owned()); // a menu trail (Settings > Voice > Pitch)
    }
    Ok(format!("{}{}", segments.join("/"), &whole[trail.len()..]))
}

/// `_spoken_url`.
fn spoken_url(caps: &Captures<'_>) -> String {
    let url = caps.get(0).map_or("", |m| m.as_str());
    let site = site_name(caps.name("host").map_or("", |m| m.as_str()));
    if url.starts_with('<') && url.ends_with('>') {
        return site;
    }
    let kept = url.trim_end_matches(&URL_TRAILING[..]);
    format!("{site}{}", &url[kept.len()..])
}

/// `_site_name`.
fn site_name(host: &str) -> String {
    let after_at = host.rsplit('@').next().unwrap_or(host);
    let before_port = after_at.split(':').next().unwrap_or(after_at);
    let host = before_port
        .trim_end_matches(&URL_TRAILING[..])
        .to_lowercase();
    let mut labels: Vec<&str> = host.split('.').filter(|l| !l.is_empty()).collect();
    if labels.is_empty() || labels.iter().all(|l| l.chars().all(py_isdigit)) {
        return host.clone(); // an IP address has no site name
    }
    if labels[0] == "www" && labels.len() > 1 {
        labels.remove(0);
    }
    if labels.len() > 1 {
        let top = labels.pop().unwrap_or("");
        if labels.len() > 1
            && top.chars().count() == 2
            && labels.last().is_some_and(|l| SECOND_LEVEL.contains(l))
        {
            labels.pop(); // bbc.co.uk
        }
    }
    labels.last().map_or_else(String::new, |l| (*l).to_owned())
}

/// `_speak_paths`.
fn speak_paths(p: &Patterns, text: &str, paths: &mut PathsArg) -> Result<String, String> {
    for caps in p.path.captures_iter(text) {
        let caps = caps.map_err(regex_error)?;
        if let Some(path) = parse_path(p, &caps)? {
            paths.add(&path)?;
        }
    }
    sub(&p.path, text, |caps| {
        let whole = caps.get(0).map_or("", |m| m.as_str());
        match parse_path(p, caps)? {
            None => Ok(whole.to_owned()),
            Some(path) => Ok(format!("{}{}", paths.spoken(&path)?, path.trailing)),
        }
    })
}

/// `_parse_path`: the spoken parts of a path, or `None` when the match is ordinary text
/// (and/or, 1/2).
fn parse_path(p: &Patterns, caps: &Captures<'_>) -> Result<Option<PathInfo>, String> {
    let raw = caps.get(0).map_or("", |m| m.as_str());
    let core = raw.trim_end_matches('.');
    let trailing = raw[core.len()..].to_owned();
    let is_separator = |c: char| c == '\\' || c == '/';
    if !core.contains(is_separator) {
        return Ok(None);
    }
    let mut segments: Vec<&str> = core
        .split(is_separator)
        .filter(|s| !s.is_empty() && !matches!(*s, "." | ".." | "~"))
        .collect();
    if segments.iter().any(|s| s.ends_with('.')) {
        return Ok(None); // abbreviations such as e.g./i.e., not folders
    }
    let root = caps.name("root").map(|m| m.as_str());
    if root.is_some_and(|r| r.starts_with(|c: char| c.is_ascii_alphabetic()))
        && !segments.is_empty()
    {
        segments.remove(0); // the drive letter of C:\
    }
    let Some(&last) = segments.last() else {
        return Ok(None);
    };
    if root.is_none() {
        for segment in &segments[..segments.len() - 1] {
            if matches(&p.dotted_name, segment)? {
                return Ok(None); // a pair of names such as Node.js/Deno or main.py/utils.py
            }
        }
    }
    let is_directory = core.ends_with(is_separator);
    let looks_like_path =
        root.is_some() || core.contains('\\') || is_directory || matches(&p.extension, last)?;
    if !looks_like_path {
        return Ok(None);
    }
    let name = if is_directory {
        last
    } else {
        match last.trim_start_matches('.').split('.').next() {
            Some(first) if !first.is_empty() => first,
            _ => last,
        }
    };
    Ok(Some(PathInfo {
        segments: segments.iter().map(|s| (*s).to_owned()).collect(),
        name: name.to_owned(),
        trailing,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speak(text: &str) -> String {
        speakable_text(text.to_owned(), &mut None).unwrap_or_else(|e| e)
    }

    #[test]
    fn drops_code_and_markdown_markers() {
        assert_eq!(
            speak("# Título\n- **negrita** y `código`\n```py\nx = 1\n```\nfin"),
            "Título negrita y código fin"
        );
        assert_eq!(speak("ver [la guía](https://a.b/c)"), "ver la guía");
    }

    #[test]
    fn emphasis_only_at_word_edges() {
        assert_eq!(
            speak("snake_case y 2**10 y a*b"),
            "snake_case y 2**10 y a*b"
        );
        assert_eq!(speak("*hola* _mundo_"), "hola mundo");
    }

    #[test]
    fn urls_keep_only_the_site_name() {
        assert_eq!(speak("mira https://www.github.com/a/b."), "mira github.");
        assert_eq!(speak("en <https://docs.bbc.co.uk/x>"), "en bbc");
        assert_eq!(speak("github.com/owner/repo ok"), "github ok");
    }

    #[test]
    fn paths_say_only_the_file_name() {
        assert_eq!(speak("edité src/app/main.py hoy"), "edité main hoy");
        assert_eq!(speak("y/o 1/2"), "y/o 1/2");
    }

    #[test]
    fn clashing_names_gain_what_tells_them_apart() {
        assert_eq!(
            speak("web/index.ts y web/index.css"),
            "index.ts y index.css"
        );
        assert_eq!(
            speak("server/src/app.py y web/src/app.py"),
            "server src app y web src app"
        );
    }

    #[test]
    fn breadcrumb_to_a_file_reads_as_a_path() {
        assert_eq!(speak("src > components > App.tsx"), "App");
        assert_eq!(
            speak("Settings > Voice > Pitch"),
            "Settings > Voice > Pitch"
        );
    }

    #[test]
    fn commit_hashes_are_dropped() {
        assert_eq!(speak("commit 1a2b3c4d listo"), "commit listo");
        assert_eq!(speak("número 1234567 ok"), "número 1234567 ok");
    }

    #[test]
    fn a_non_spoken_paths_object_fails_like_python() {
        let err = speakable_text("src/a/b.ts".to_owned(), &mut Some(serde_json::json!([])));
        assert_eq!(
            err,
            Err("AttributeError: 'list' object has no attribute 'add'".to_owned())
        );
        let ok = speakable_text("sin rutas".to_owned(), &mut Some(serde_json::json!(0)));
        assert_eq!(ok, Ok("sin rutas".to_owned()));
    }

    #[test]
    fn spoken_paths_struct_disambiguates_by_folders() {
        let make = |segments: &[&str]| PathInfo {
            segments: segments.iter().map(|s| (*s).to_owned()).collect(),
            name: "app".to_owned(),
            trailing: String::new(),
        };
        let mut paths = SpokenPaths::new();
        let server = make(&["server", "src", "app.py"]);
        let web = make(&["web", "src", "app.py"]);
        assert!(paths.add(&server).is_ok() && paths.add(&web).is_ok());
        assert_eq!(paths.spoken(&server), Ok("server src app".to_owned()));
        assert_eq!(paths.spoken(&web), Ok("web src app".to_owned()));
    }

    #[test]
    fn url_lookbehind_is_not_case_folded() {
        assert_eq!(
            speak("ver \u{345}https://example.com/docs ahora"),
            "ver \u{345}example ahora"
        );
        assert_eq!(speak("see HTTPS://Example.com/x"), "see example");
    }
}
