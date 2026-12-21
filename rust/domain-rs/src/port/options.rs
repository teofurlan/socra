//! Port of `server/src/socra_server/domain/options.py`.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::{Value, json};
use unicode_normalization::{UnicodeNormalization, char::canonical_combining_class};

use super::pyrepr::py_repr;
use super::vocabulary::py_strip;

const FUZZY_THRESHOLD: f64 = 0.8;
const FUZZY_MIN_LENGTH: usize = 4;
const MAX_OPTIONS: usize = 10;

const ORDINAL_WORDS: [&[&str]; 10] = [
    &[
        "1", "uno", "una", "primero", "primera", "primer", "one", "first",
    ],
    &["2", "dos", "segundo", "segunda", "two", "second"],
    &[
        "3", "tres", "tercero", "tercera", "tercer", "three", "third",
    ],
    &["4", "cuatro", "cuarto", "cuarta", "four", "fourth"],
    &["5", "cinco", "quinto", "quinta", "five", "fifth"],
    &["6", "seis", "sexto", "sexta", "six", "sixth"],
    &["7", "siete", "septimo", "septima", "seven", "seventh"],
    &["8", "ocho", "octavo", "octava", "eight", "eighth"],
    &["9", "nueve", "noveno", "novena", "nine", "ninth"],
    &["10", "diez", "decimo", "decima", "ten", "tenth"],
];

/// Words that may surround an ordinal without changing what it means ("la opcion dos").
const FILLERS: [&str; 28] = [
    "la", "el", "lo", "los", "opcion", "option", "numero", "number", "the", "a", "de", "por",
    "con", "elijo", "quiero", "voy", "prefiero", "me", "quedo", "i", "choose", "pick", "take",
    "will", "ill", "go", "with", "want",
];

/// Port of `normalize`: lowercase, strip accents and punctuation, collapse whitespace.
pub fn normalize(text: String) -> Result<String, String> {
    let plain: String = text
        .to_lowercase()
        .nfkd()
        .filter(|&c| canonical_combining_class(c) == 0)
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                ' '
            }
        })
        .collect();
    Ok(plain.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Position named by an answer that is only an ordinal plus filler words.
fn ordinal_index(tokens: &[&str]) -> Option<usize> {
    let is_filler = |t: &&str| FILLERS.contains(t);
    let numbers: Vec<&&str> = tokens.iter().filter(|t| !is_filler(t)).collect();
    let [word] = numbers.as_slice() else {
        return None;
    };
    ORDINAL_WORDS.iter().position(|words| words.contains(*word))
}

/// `difflib.SequenceMatcher(None, a, b).ratio()`, with its autojunk heuristic on `b`.
fn similarity(a: &[char], b: &[char]) -> f64 {
    let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
    for (j, &c) in b.iter().enumerate() {
        b2j.entry(c).or_default().push(j);
    }
    if b.len() >= 200 {
        let popular = b.len() / 100 + 1;
        b2j.retain(|_, positions| positions.len() <= popular);
    }
    let mut matched = 0;
    let mut queue = vec![(0, a.len(), 0, b.len())];
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest_match(a, b, &b2j, (alo, ahi, blo, bhi));
        if k > 0 {
            matched += k;
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    match a.len() + b.len() {
        0 => 1.0,
        total => 2.0 * matched as f64 / total as f64,
    }
}

fn longest_match(
    a: &[char],
    b: &[char],
    b2j: &HashMap<char, Vec<usize>>,
    (alo, ahi, blo, bhi): (usize, usize, usize, usize),
) -> (usize, usize, usize) {
    let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0);
    let mut j2len: HashMap<usize, usize> = HashMap::new();
    for (i, ch) in a.iter().enumerate().take(ahi).skip(alo) {
        let mut next: HashMap<usize, usize> = HashMap::new();
        for &j in b2j.get(ch).into_iter().flatten() {
            if j < blo {
                continue;
            }
            if j >= bhi {
                break;
            }
            let k = j
                .checked_sub(1)
                .and_then(|p| j2len.get(&p))
                .copied()
                .unwrap_or(0)
                + 1;
            next.insert(j, k);
            if k > bestsize {
                (besti, bestj, bestsize) = (i + 1 - k, j + 1 - k, k);
            }
        }
        j2len = next;
    }
    // Extend over popular elements that the index leaves out.
    while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
        (besti, bestj, bestsize) = (besti - 1, bestj - 1, bestsize + 1);
    }
    while besti + bestsize < ahi
        && bestj + bestsize < bhi
        && a[besti + bestsize] == b[bestj + bestsize]
    {
        bestsize += 1;
    }
    (besti, bestj, bestsize)
}

/// Port of `match_option`: the one option the answer names, or `None` when none or several fit.
pub fn match_option(transcript: String, options: Vec<String>) -> Result<Option<String>, String> {
    let spoken = normalize(transcript)?;
    if spoken.is_empty() || options.is_empty() {
        return Ok(None);
    }
    let normalized = options
        .iter()
        .map(|o| normalize(o.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let tokens: Vec<&str> = spoken.split(' ').collect();
    let position = ordinal_index(&tokens).filter(|&p| p < options.len());
    let exact: Vec<usize> = (0..options.len())
        .filter(|&i| normalized[i] == spoken)
        .collect();
    if let [only] = exact.as_slice()
        && position.is_none_or(|p| p == *only)
    {
        return Ok(Some(options[*only].clone()));
    }
    let mut nominated: BTreeSet<usize> = position.into_iter().collect();
    let padded = format!(" {spoken} ");
    let spoken_chars: Vec<char> = spoken.chars().collect();
    for (i, option) in normalized.iter().enumerate() {
        if option.is_empty() {
            continue;
        }
        let fuzzy = || {
            let chars: Vec<char> = option.chars().collect();
            chars.len() >= FUZZY_MIN_LENGTH && similarity(&spoken_chars, &chars) >= FUZZY_THRESHOLD
        };
        if padded.contains(&format!(" {option} ")) || fuzzy() {
            nominated.insert(i);
        }
    }
    Ok(match nominated.iter().collect::<Vec<_>>().as_slice() {
        [one] => Some(options[**one].clone()),
        _ => None,
    })
}

fn problem(field: &str, message: &str) -> Value {
    json!({"field": field, "message": message})
}

/// Port of `parse_options`: the stripped options and the errors, as the `$tuple` marker.
pub fn parse_options(options: Value, multiple: bool) -> Result<Value, String> {
    let done = |cleaned: Vec<Value>, errors: Vec<Value>| Ok(json!({"$tuple": [cleaned, errors]}));
    let items = match &options {
        Value::Null if multiple => {
            return done(vec![], vec![problem("multiple", "multiple needs options")]);
        }
        Value::Null => return done(vec![], vec![]),
        Value::Array(items) if !items.is_empty() => items,
        _ => {
            return done(
                vec![],
                vec![problem(
                    "options",
                    "options must be a non-empty list of strings",
                )],
            );
        }
    };
    let mut errors = Vec::new();
    if items.len() > MAX_OPTIONS {
        errors.push(problem(
            "options",
            &format!("at most {MAX_OPTIONS} options"),
        ));
    }
    let mut cleaned = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (i, item) in items.iter().enumerate() {
        let Some(option) = item.as_str().map(py_strip).filter(|o| !o.is_empty()) else {
            errors.push(problem(
                &format!("options[{i}]"),
                "must be a non-empty string",
            ));
            continue;
        };
        if !seen.insert(caseless::default_case_fold_str(option)) {
            errors.push(problem(
                &format!("options[{i}]"),
                &format!("duplicate option {}", py_repr(option)),
            ));
            continue;
        }
        cleaned.push(Value::String(option.to_string()));
    }
    done(if errors.is_empty() { cleaned } else { vec![] }, errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(answer: &str, options: &[&str]) -> Option<String> {
        match_option(
            answer.into(),
            options.iter().map(|o| o.to_string()).collect(),
        )
        .unwrap()
    }

    #[test]
    fn normalize_strips_accents_and_punctuation() {
        assert_eq!(normalize("  ¡Sí,  QUIERO!  ".into()).unwrap(), "si quiero");
        assert_eq!(normalize("ｆｕｌｌ１".into()).unwrap(), "full1");
    }

    #[test]
    fn ordinals_and_exact_words_pick_an_option() {
        assert_eq!(
            pick("la segunda", &["Rojo", "Verde"]).as_deref(),
            Some("Verde")
        );
        assert_eq!(
            pick("quiero verde", &["Rojo", "Verde"]).as_deref(),
            Some("Verde")
        );
        assert_eq!(pick("one", &["Two", "One"]), None);
        assert_eq!(pick("verdee", &["Rojo", "Verde"]).as_deref(), Some("Verde"));
        assert_eq!(pick("", &["a"]), None);
    }

    #[test]
    fn short_options_are_never_fuzzy() {
        assert_eq!(pick("now", &["No", "Yes"]), None);
    }

    #[test]
    fn similarity_matches_difflib() {
        let chars = |s: &str| s.chars().collect::<Vec<_>>();
        assert!((similarity(&chars("abcd"), &chars("bcde")) - 0.75).abs() < 1e-12);
        assert!((similarity(&chars(""), &chars("")) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn parse_options_reports_every_problem() {
        let run = |v: Value, m| parse_options(v, m).unwrap();
        assert_eq!(
            run(json!(["  Yes ", "No"]), false),
            json!({"$tuple": [["Yes", "No"], []]})
        );
        assert_eq!(
            run(json!(["Yes", " yes ", 3]), false),
            json!({"$tuple": [[], [
                {"field": "options[1]", "message": "duplicate option 'yes'"},
                {"field": "options[2]", "message": "must be a non-empty string"},
            ]]})
        );
        assert_eq!(
            run(Value::Null, true),
            json!({"$tuple": [[], [{"field": "multiple", "message": "multiple needs options"}]]})
        );
    }
}
