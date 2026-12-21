//! Port of `server/src/socra_server/domain/structures.py`.
//!
//! Python is dynamically typed and the recorded cases feed every reducer arbitrary JSON, so
//! the first half of this module is a small model of the Python behavior the original leans on
//! (subscripts, iteration, comparison, `repr`), with the exact `TypeError`/`KeyError` texts.

use std::cmp::Ordering;

use num_bigint::BigInt;
use serde_json::{Map, Value, json};

use super::pyrepr::py_repr as py_repr_str;
use super::vocabulary::py_strip;

type R<T> = Result<T, String>;

const MAX_NUMBER: i128 = 9999;
const MAX_TEXT_CHARS: usize = 8;
const MAX_TREE_DEPTH: usize = 5;
const MAX_ARRAY_ITEMS: usize = 12;
const DEFAULT_BUCKETS: i128 = 5;
/// Not a Python limit: `range(n)` of a larger count never finishes there either.
const MAX_RANGE: i128 = 50_000_000;
const WALK_LIMIT: usize = 900;

// ---------------------------------------------------------------------------
// Python's dynamic values, as a view over `serde_json::Value`
// ---------------------------------------------------------------------------

enum Py<'a> {
    None,
    Bool(bool),
    Int(i128),
    /// An int beyond `i128`, which the recording sends as `{"$int": "digits"}`.
    Big(BigInt),
    Float(f64),
    Str(&'a str),
    List(&'a Vec<Value>),
    Tuple(&'a Vec<Value>),
    Dict(&'a Map<String, Value>),
    /// A `set`, in the recorded order.
    Set(&'a Vec<Value>),
    /// `bytes`: its items are the byte values.
    Bytes(&'a Vec<Value>),
    Other(&'static str),
}

fn view(v: &Value) -> Py<'_> {
    match v {
        Value::Null => Py::None,
        Value::Bool(b) => Py::Bool(*b),
        Value::Number(n) => n
            .as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from))
            .map_or_else(|| Py::Float(n.as_f64().unwrap_or(f64::NAN)), Py::Int),
        Value::String(s) => Py::Str(s),
        Value::Array(a) => Py::List(a),
        Value::Object(m) => marker(m).unwrap_or(Py::Dict(m)),
    }
}

fn marker(m: &Map<String, Value>) -> Option<Py<'_>> {
    if m.len() != 1 {
        return None;
    }
    let (key, inner) = m.iter().next()?;
    match (key.as_str(), inner) {
        ("$num", Value::String(s)) => Some(Py::Float(match s.as_str() {
            "NaN" => f64::NAN,
            "Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            "-0" => -0.0,
            _ => return None,
        })),
        ("$int", Value::String(s)) => s.parse::<i128>().map(Py::Int).ok().or_else(|| {
            let digits = s.strip_prefix('-').unwrap_or(s);
            (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
                .then(|| s.parse::<BigInt>().ok().map(Py::Big))
                .flatten()
        }),
        ("$tuple", Value::Array(a)) => Some(Py::Tuple(a)),
        ("$object", Value::Object(o)) => Some(Py::Dict(o)),
        ("$set", Value::Array(a)) => Some(Py::Set(a)),
        ("$bytes", Value::Array(a)) => Some(Py::Bytes(a)),
        ("$set", _) => Some(Py::Other("set")),
        ("$bytes", _) => Some(Py::Other("bytes")),
        ("$dict", _) => Some(Py::Other("dict")),
        _ => None,
    }
}

fn type_name(p: &Py<'_>) -> &'static str {
    match p {
        Py::None => "NoneType",
        Py::Bool(_) => "bool",
        Py::Int(_) | Py::Big(_) => "int",
        Py::Set(_) => "set",
        Py::Bytes(_) => "bytes",
        Py::Float(_) => "float",
        Py::Str(_) => "str",
        Py::List(_) => "list",
        Py::Tuple(_) => "tuple",
        Py::Dict(_) => "dict",
        Py::Other(name) => name,
    }
}

/// The Python type name of a JSON value.
pub(super) fn py_type_name(v: &Value) -> &'static str {
    type_name(&view(v))
}

fn int_value(i: i128) -> Value {
    if let Ok(small) = i64::try_from(i) {
        json!(small)
    } else if let Ok(big) = u64::try_from(i) {
        json!(big)
    } else {
        json!({"$int": i.to_string()})
    }
}

fn is_int(v: &Value) -> bool {
    matches!(view(v), Py::Int(_) | Py::Big(_))
}

fn is_str(v: &Value, text: &str) -> bool {
    matches!(view(v), Py::Str(s) if s == text)
}

fn serr(message: &str) -> String {
    format!("socra_server.domain.structures.StructureError: {message}")
}

/// `value[key]` with a `str` key.
pub(super) fn subscript_str<'a>(v: &'a Value, key: &str) -> R<&'a Value> {
    match view(v) {
        Py::Dict(m) => m
            .get(key)
            .ok_or_else(|| format!("KeyError: {}", py_repr_str(key))),
        Py::List(_) => Err("TypeError: list indices must be integers or slices, not str".into()),
        Py::Tuple(_) => Err("TypeError: tuple indices must be integers or slices, not str".into()),
        Py::Str(_) => Err("TypeError: string indices must be integers, not 'str'".into()),
        Py::Bytes(_) | Py::Other("bytes") => {
            Err("TypeError: byte indices must be integers or slices, not str".into())
        }
        other => Err(format!(
            "TypeError: '{}' object is not subscriptable",
            type_name(&other)
        )),
    }
}

/// `value[index]` with an `int` index.
pub(super) fn subscript_int(v: &Value, index: usize) -> R<Value> {
    match view(v) {
        Py::List(l) => l
            .get(index)
            .cloned()
            .ok_or_else(|| "IndexError: list index out of range".to_string()),
        Py::Tuple(l) => l
            .get(index)
            .cloned()
            .ok_or_else(|| "IndexError: tuple index out of range".to_string()),
        Py::Str(s) => s
            .chars()
            .nth(index)
            .map(|c| Value::String(c.to_string()))
            .ok_or_else(|| "IndexError: string index out of range".to_string()),
        // The keys of a dict that came through JSON are all `str`: an int key never finds one.
        Py::Dict(_) => Err(format!("KeyError: {index}")),
        Py::Bytes(l) => l
            .get(index)
            .cloned()
            .ok_or_else(|| "IndexError: index out of range".to_string()),
        other => Err(format!(
            "TypeError: '{}' object is not subscriptable",
            type_name(&other)
        )),
    }
}

/// The `ValueError` of `a, b = value` when `value` holds `count` items instead of two. Python
/// words it with the count only for a list, a tuple and a dict.
pub(super) fn unpack_count_error(v: &Value, count: usize) -> String {
    let with_count = matches!(view(v), Py::List(_) | Py::Tuple(_) | Py::Dict(_));
    if count < 2 {
        format!("ValueError: not enough values to unpack (expected 2, got {count})")
    } else if with_count {
        format!("ValueError: too many values to unpack (expected 2, got {count})")
    } else {
        "ValueError: too many values to unpack (expected 2)".to_string()
    }
}

/// `value.get(key)`: only a dict has it.
fn dict_get<'a>(v: &'a Value, key: &str) -> R<Option<&'a Value>> {
    match view(v) {
        Py::Dict(m) => Ok(m.get(key)),
        other => Err(format!(
            "AttributeError: '{}' object has no attribute 'get'",
            type_name(&other)
        )),
    }
}

/// `list(value)` / `for x in value`.
pub(super) fn py_iter(v: &Value) -> R<Vec<Value>> {
    match view(v) {
        Py::List(l) | Py::Tuple(l) | Py::Set(l) | Py::Bytes(l) => Ok(l.clone()),
        Py::Str(s) => Ok(s.chars().map(|c| Value::String(c.to_string())).collect()),
        Py::Dict(m) => Ok(m.keys().map(|k| Value::String(k.clone())).collect()),
        other => Err(format!(
            "TypeError: '{}' object is not iterable",
            type_name(&other)
        )),
    }
}

pub(super) fn py_truthy(v: &Value) -> bool {
    match view(v) {
        Py::None => false,
        Py::Bool(b) => b,
        Py::Int(i) => i != 0,
        Py::Big(_) => true,
        Py::Float(f) => f != 0.0,
        Py::Str(s) => !s.is_empty(),
        Py::List(l) | Py::Tuple(l) | Py::Set(l) | Py::Bytes(l) => !l.is_empty(),
        Py::Dict(m) => !m.is_empty(),
        Py::Other(_) => true,
    }
}

pub(super) fn py_len(v: &Value) -> R<usize> {
    match view(v) {
        Py::List(l) | Py::Tuple(l) | Py::Set(l) | Py::Bytes(l) => Ok(l.len()),
        Py::Str(s) => Ok(s.chars().count()),
        Py::Dict(m) => Ok(m.len()),
        other => Err(format!(
            "TypeError: object of type '{}' has no len()",
            type_name(&other)
        )),
    }
}

#[derive(Clone)]
enum Num {
    I(i128),
    B(BigInt),
    F(f64),
}

impl Num {
    /// The value as an arbitrary-precision int; `None` for a float.
    fn big(self) -> Option<BigInt> {
        match self {
            Self::I(i) => Some(BigInt::from(i)),
            Self::B(b) => Some(b),
            Self::F(_) => None,
        }
    }
}

fn num(v: &Value) -> Option<Num> {
    match view(v) {
        Py::Bool(b) => Some(Num::I(i128::from(b))),
        Py::Int(i) => Some(Num::I(i)),
        Py::Big(b) => Some(Num::B(b)),
        Py::Float(f) => Some(Num::F(f)),
        _ => None,
    }
}

fn cmp_int_float(i: &BigInt, f: f64) -> Option<Ordering> {
    if f.is_nan() {
        return None;
    }
    if f.is_infinite() {
        return Some(if f > 0.0 {
            Ordering::Less
        } else {
            Ordering::Greater
        });
    }
    let floor = f.floor();
    // `{:.0}` prints the exact integer value of a float.
    let floor_int: BigInt = format!("{floor:.0}").parse().ok()?;
    Some(match i.cmp(&floor_int) {
        Ordering::Equal if f > floor => Ordering::Less,
        other => other,
    })
}

fn num_cmp(a: Num, b: Num) -> Option<Ordering> {
    match (a, b) {
        (Num::F(x), Num::F(y)) => x.partial_cmp(&y),
        (Num::F(x), i) => cmp_int_float(&i.big()?, x).map(Ordering::reverse),
        (i, Num::F(y)) => cmp_int_float(&i.big()?, y),
        (Num::I(x), Num::I(y)) => Some(x.cmp(&y)),
        (x, y) => Some(x.big()?.cmp(&y.big()?)),
    }
}

/// Python `==`.
fn py_eq(a: &Value, b: &Value) -> bool {
    if let (Some(x), Some(y)) = (num(a), num(b)) {
        return num_cmp(x, y) == Some(Ordering::Equal);
    }
    match (view(a), view(b)) {
        (Py::None, Py::None) => true,
        (Py::Str(x), Py::Str(y)) => x == y,
        (Py::List(x), Py::List(y)) | (Py::Tuple(x), Py::Tuple(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q))
        }
        (Py::Dict(x), Py::Dict(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        _ => false,
    }
}

fn unsupported(symbol: &str, a: &Value, b: &Value) -> String {
    format!(
        "TypeError: '{symbol}' not supported between instances of '{}' and '{}'",
        type_name(&view(a)),
        type_name(&view(b))
    )
}

/// Python `a < b`.
fn py_lt(a: &Value, b: &Value) -> R<bool> {
    if let (Some(x), Some(y)) = (num(a), num(b)) {
        return Ok(num_cmp(x, y) == Some(Ordering::Less));
    }
    match (view(a), view(b)) {
        (Py::Str(x), Py::Str(y)) => Ok(x < y),
        (Py::List(x), Py::List(y)) | (Py::Tuple(x), Py::Tuple(y)) => {
            for (p, q) in x.iter().zip(y) {
                if !py_eq(p, q) {
                    return py_lt(p, q);
                }
            }
            Ok(x.len() < y.len())
        }
        _ => Err(unsupported("<", a, b)),
    }
}

/// Python `str(float)` / `repr(float)`.
fn py_float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let sign = if x.is_sign_negative() { "-" } else { "" };
    if x == 0.0 {
        return format!("{sign}0.0");
    }
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    if (-4..16).contains(&exp) {
        if exp >= 0 {
            let int_len = usize::try_from(exp).unwrap_or(0) + 1;
            let padded = format!("{digits:0<int_len$}");
            let (int_part, frac) = padded.split_at(int_len);
            format!(
                "{sign}{int_part}.{}",
                if frac.is_empty() { "0" } else { frac }
            )
        } else {
            let zeros = "0".repeat(usize::try_from(-exp - 1).unwrap_or(0));
            format!("{sign}0.{zeros}{digits}")
        }
    } else {
        let (head, tail) = digits.split_at(1);
        let point = if tail.is_empty() {
            String::new()
        } else {
            format!(".{tail}")
        };
        let exp_sign = if exp < 0 { '-' } else { '+' };
        format!("{sign}{head}{point}e{exp_sign}{:02}", exp.abs())
    }
}

/// Python `repr(value)`.
pub(super) fn py_repr(v: &Value) -> String {
    match view(v) {
        Py::None => "None".into(),
        Py::Bool(true) => "True".into(),
        Py::Bool(false) => "False".into(),
        Py::Int(i) => i.to_string(),
        Py::Big(b) => b.to_string(),
        Py::Float(f) => py_float_repr(f),
        Py::Str(s) => py_repr_str(s),
        Py::List(l) => format!("[{}]", l.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Py::Tuple(l) if l.len() == 1 => format!("({},)", py_repr(&l[0])),
        Py::Tuple(l) => format!("({})", l.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Py::Dict(m) => format!(
            "{{{}}}",
            m.iter()
                .map(|(k, x)| format!("{}: {}", py_repr_str(k), py_repr(x)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Py::Set(_) => "<set>".into(),
        Py::Bytes(_) => "<bytes>".into(),
        Py::Other(name) => format!("<{name}>"),
    }
}

/// Python `str(value)`.
pub(super) fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// `a | {pairs}` for a dict: replaced keys keep their place, new keys go last.
fn with(state: &Value, updates: Vec<(&str, Value)>) -> R<Value> {
    match view(state) {
        Py::Dict(m) => {
            let mut out = m.clone();
            for (k, v) in updates {
                out.insert(k.to_string(), v);
            }
            Ok(Value::Object(out))
        }
        other => Err(format!(
            "TypeError: unsupported operand type(s) for |: '{}' and 'dict'",
            type_name(&other)
        )),
    }
}

fn unhashable(v: &Value) -> R<()> {
    match view(v) {
        Py::List(_) | Py::Dict(_) | Py::Set(_) | Py::Other("set") => Err(format!(
            "TypeError: unhashable type: '{}'",
            type_name(&view(v))
        )),
        _ => Ok(()),
    }
}

/// A dict whose keys compare the Python way (`1 == 1.0 == True`).
struct PyMap<T> {
    entries: Vec<(Value, T)>,
}

impl<T> PyMap<T> {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    fn find(&self, key: &Value) -> Option<usize> {
        self.entries.iter().position(|(k, _)| py_eq(k, key))
    }

    fn set(&mut self, key: Value, value: T) -> R<()> {
        unhashable(&key)?;
        match self.find(&key) {
            Some(at) => self.entries[at].1 = value,
            None => self.entries.push((key, value)),
        }
        Ok(())
    }

    /// `map[key]`
    fn at(&self, key: &Value) -> R<usize> {
        unhashable(key)?;
        self.find(key)
            .ok_or_else(|| format!("KeyError: {}", py_repr(key)))
    }
}

// ---------------------------------------------------------------------------
// Kinds
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Array,
    Stack,
    Queue,
    HashTable,
    Tree,
}

impl Kind {
    /// `MAX_ITEMS[kind]` and friends: the dict lookup, with its errors.
    fn lookup(v: &Value) -> R<Self> {
        unhashable(v)?;
        match view(v) {
            Py::Str("array") => Ok(Self::Array),
            Py::Str("stack") => Ok(Self::Stack),
            Py::Str("queue") => Ok(Self::Queue),
            Py::Str("hashTable") => Ok(Self::HashTable),
            Py::Str("tree") => Ok(Self::Tree),
            _ => Err(format!("KeyError: {}", py_repr(v))),
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Array => "an array",
            Self::Stack => "a stack",
            Self::Queue => "a queue",
            Self::HashTable => "a hash table",
            Self::Tree => "a tree",
        }
    }

    const fn cap(self) -> usize {
        match self {
            Self::Stack | Self::Queue => 10,
            Self::Array | Self::HashTable | Self::Tree => MAX_ARRAY_ITEMS,
        }
    }

    const fn operations(self) -> &'static [&'static str] {
        match self {
            Self::Array => &["set", "swap", "compare", "highlight"],
            Self::Stack => &["push", "pop", "peek"],
            Self::Queue => &["enqueue", "dequeue", "peek"],
            Self::HashTable => &["insert", "lookup", "remove"],
            Self::Tree => &["insert", "lookup", "highlight"],
        }
    }
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

/// Port of `item_problem` for any JSON value (`structures.py:59`).
pub(super) fn item_problem_value(value: &Value) -> Option<String> {
    match view(value) {
        Py::Int(i) => (i.unsigned_abs() > MAX_NUMBER.unsigned_abs())
            .then(|| format!("numbers are between -{MAX_NUMBER} and {MAX_NUMBER}, got {i}")),
        Py::Big(b) => Some(format!(
            "numbers are between -{MAX_NUMBER} and {MAX_NUMBER}, got {b}"
        )),
        Py::Str(s) => {
            let text = py_strip(s);
            if text.is_empty() {
                Some("text must not be blank".into())
            } else if text.contains('\n') || text.contains('\r') {
                Some("text must fit on one line".into())
            } else {
                let count = text.chars().count();
                (count > MAX_TEXT_CHARS)
                    .then(|| format!("text holds at most {MAX_TEXT_CHARS} characters, got {count}"))
            }
        }
        _ => Some("a value must be a whole number or text".into()),
    }
}

/// Port of `item_problem` (`server/src/socra_server/domain/structures.py:59`).
pub fn item_problem(value: Value) -> Result<Option<String>, String> {
    Ok(item_problem_value(&value))
}

fn clean(value: &Value) -> Value {
    match view(value) {
        Py::Str(s) => Value::String(py_strip(s).to_string()),
        _ => value.clone(),
    }
}

fn show(value: &Value) -> String {
    py_repr(value)
}

fn key_problem(holder: &Value, key: &Value) -> R<Option<String>> {
    let kind = subscript_str(holder, "kind")?;
    if is_str(kind, "tree") {
        let ok = matches!(view(key), Py::Int(i) if i.unsigned_abs() <= MAX_NUMBER.unsigned_abs());
        return Ok((!ok).then(|| {
            format!("tree keys must be whole numbers between -{MAX_NUMBER} and {MAX_NUMBER}")
        }));
    }
    let default = json!("mod");
    let rule = dict_get(holder, "hash")?.unwrap_or(&default);
    if is_str(rule, "mod") {
        if !is_int(key) {
            return Ok(Some("the mod rule needs whole-number keys".into()));
        }
        return Ok(item_problem_value(key));
    }
    if !matches!(view(key), Py::Str(_)) {
        return Ok(Some("the charSum rule needs text keys".into()));
    }
    Ok(item_problem_value(key))
}

// ---------------------------------------------------------------------------
// Initial state
// ---------------------------------------------------------------------------

/// Port of `initial_state` (`server/src/socra_server/domain/structures.py:106`).
pub fn initial_state(params: Value) -> Result<Value, String> {
    let kind_value = subscript_str(&params, "kind")?;
    let empty = json!([]);
    let raw_items = dict_get(&params, "items")?.unwrap_or(&empty);
    let items: Vec<Value> = py_iter(raw_items)?.iter().map(clean).collect();
    let kind = Kind::lookup(kind_value)?;
    let cap = kind.cap();
    if items.len() > cap {
        return Err(serr(&format!(
            "{} holds at most {cap} items, got {}",
            kind.name(),
            items.len()
        )));
    }
    match kind {
        Kind::Array | Kind::Stack | Kind::Queue => {
            if kind == Kind::Array && items.is_empty() {
                return Err(serr("an array needs at least one item"));
            }
            for value in &items {
                if let Some(problem) = item_problem_value(value) {
                    return Err(serr(&problem));
                }
            }
            return Ok(json!({"kind": kind_value, "items": items, "last": null}));
        }
        Kind::HashTable | Kind::Tree => {}
    }
    let mut state = if kind == Kind::HashTable {
        let hash = dict_get(&params, "hash")?
            .cloned()
            .unwrap_or_else(|| json!("mod"));
        let count = match dict_get(&params, "buckets")? {
            None => DEFAULT_BUCKETS,
            Some(v) => match view(v) {
                Py::Int(i) => i,
                Py::Bool(b) => i128::from(b),
                // `range` of a huge count never finishes; a very negative one is empty.
                Py::Big(b) if b.sign() == num_bigint::Sign::Minus => 0,
                Py::Big(_) => return Err("MemoryError".into()),
                other => {
                    return Err(format!(
                        "TypeError: '{}' object cannot be interpreted as an integer",
                        type_name(&other)
                    ));
                }
            },
        };
        if count > MAX_RANGE {
            return Err("MemoryError".into());
        }
        let buckets = vec![json!([]); usize::try_from(count.max(0)).unwrap_or(0)];
        json!({"kind": kind_value, "hash": hash, "buckets": buckets, "last": null})
    } else {
        json!({"kind": kind_value, "nodes": [], "last": null})
    };
    for key in items {
        let args = json!({"key": key});
        state = if kind == Kind::HashTable {
            reduce_hash_table(&state, "insert", &args)?
        } else {
            reduce_tree(&state, "insert", &args)?
        };
    }
    with(&state, vec![("last", Value::Null)])
}

// ---------------------------------------------------------------------------
// Reducers
// ---------------------------------------------------------------------------

fn index_problem(index: &Value, count: usize) -> R<Option<String>> {
    // `0 <= index < count`
    let Some(n) = num(index) else {
        return Err(format!(
            "TypeError: '<=' not supported between instances of 'int' and '{}'",
            type_name(&view(index))
        ));
    };
    let inside = num_cmp(Num::I(0), n.clone()).is_some_and(Ordering::is_le)
        && num_cmp(n, Num::I(count as i128)) == Some(Ordering::Less);
    if inside {
        return Ok(None);
    }
    let plural = if count == 1 { "" } else { "s" };
    Ok(Some(format!(
        "index {} is outside the array, which has {count} item{plural} (valid 0-{})",
        py_str(index),
        count as i128 - 1
    )))
}

fn check_indexes(indexes: &[Value], count: usize) -> R<()> {
    for index in indexes {
        if let Some(problem) = index_problem(index, count)? {
            return Err(serr(&problem));
        }
    }
    Ok(())
}

/// `items[index]`'s position, or the error Python raises for that kind of index.
fn list_position(len: usize, index: &Value) -> R<usize> {
    match view(index) {
        Py::Int(i) => usize::try_from(i)
            .ok()
            .filter(|&at| at < len)
            .ok_or_else(|| "IndexError: list index out of range".to_string()),
        Py::Big(_) => Err("IndexError: list index out of range".to_string()),
        Py::Bool(b) => usize::from(b)
            .lt(&len)
            .then_some(usize::from(b))
            .ok_or_else(|| "IndexError: list index out of range".to_string()),
        other => Err(format!(
            "TypeError: list indices must be integers or slices, not {}",
            type_name(&other)
        )),
    }
}

fn order(a: &Value, b: &Value) -> R<&'static str> {
    if is_int(a) != is_int(b) {
        return Err(serr(&format!(
            "cannot compare {} with {}: a number and text",
            show(a),
            show(b)
        )));
    }
    Ok(if py_lt(a, b)? {
        "less"
    } else if py_lt(b, a)? {
        "greater"
    } else {
        "equal"
    })
}

fn reduce_array(state: &Value, op: &str, args: &Value) -> R<Value> {
    let mut items = py_iter(subscript_str(state, "items")?)?;
    if op == "set" {
        let index = subscript_str(args, "index")?;
        check_indexes(std::slice::from_ref(index), items.len())?;
        let at = list_position(items.len(), index)?;
        let previous = items[at].clone();
        let value = subscript_str(args, "value")?;
        items[at] = value.clone();
        let last = json!({"op": "set", "index": index, "value": value, "previous": previous});
        return with(state, vec![("items", Value::Array(items)), ("last", last)]);
    }
    let indexes = py_iter(subscript_str(args, "indexes")?)?;
    let indexes_len = indexes.len();
    check_indexes(&indexes, items.len())?;
    match op {
        "swap" => {
            let [i, j] = indexes.as_slice() else {
                // `indexes` is the `list(...)` made above, so Python words the count.
                return Err(unpack_count_error(&Value::Array(indexes), indexes_len));
            };
            if py_eq(i, j) {
                return Err(serr("swap needs two different indexes"));
            }
            let (pi, pj) = (
                list_position(items.len(), j)?,
                list_position(items.len(), i)?,
            );
            items.swap(pj, pi);
            let last = json!({"op": "swap", "indexes": indexes});
            with(state, vec![("items", Value::Array(items)), ("last", last)])
        }
        "compare" => {
            let (a, b) = (
                indexes
                    .first()
                    .ok_or("IndexError: list index out of range")?,
                indexes
                    .get(1)
                    .ok_or("IndexError: list index out of range")?,
            );
            if py_eq(a, b) {
                return Err(serr("compare needs two different indexes"));
            }
            let left = &items[list_position(items.len(), a)?];
            let right = &items[list_position(items.len(), b)?];
            let result = order(left, right)?;
            let last = json!({"op": "compare", "indexes": indexes, "result": result});
            with(state, vec![("last", last)])
        }
        _ => with(
            state,
            vec![("last", json!({"op": "highlight", "indexes": indexes}))],
        ),
    }
}

fn reduce_stack(state: &Value, op: &str, args: &Value) -> R<Value> {
    let mut items = py_iter(subscript_str(state, "items")?)?;
    if op == "push" {
        if items.len() >= Kind::Stack.cap() {
            return Err(serr(&format!(
                "the stack is full ({} items)",
                Kind::Stack.cap()
            )));
        }
        let value = subscript_str(args, "value")?;
        items.push(value.clone());
        let last = json!({"op": "push", "index": items.len() - 1, "value": value});
        return with(state, vec![("items", Value::Array(items)), ("last", last)]);
    }
    let Some(top) = items.len().checked_sub(1) else {
        return Err(serr(&format!("cannot {op} an empty stack")));
    };
    if op == "peek" {
        let last = json!({"op": "peek", "index": top, "value": items[top]});
        return with(state, vec![("last", last)]);
    }
    let value = items.pop().unwrap_or(Value::Null); // INFALLIBLE: items is not empty here
    let last = json!({"op": "pop", "index": top, "value": value});
    with(state, vec![("items", Value::Array(items)), ("last", last)])
}

fn reduce_queue(state: &Value, op: &str, args: &Value) -> R<Value> {
    let mut items = py_iter(subscript_str(state, "items")?)?;
    if op == "enqueue" {
        if items.len() >= Kind::Queue.cap() {
            return Err(serr(&format!(
                "the queue is full ({} items)",
                Kind::Queue.cap()
            )));
        }
        let value = subscript_str(args, "value")?;
        items.push(value.clone());
        let last = json!({"op": "enqueue", "index": items.len() - 1, "value": value});
        return with(state, vec![("items", Value::Array(items)), ("last", last)]);
    }
    if items.is_empty() {
        return Err(serr(if op == "dequeue" {
            "cannot dequeue from an empty queue"
        } else {
            "cannot peek an empty queue"
        }));
    }
    if op == "peek" {
        let last = json!({"op": "peek", "index": 0, "value": items[0]});
        return with(state, vec![("last", last)]);
    }
    let value = items.remove(0);
    let last = json!({"op": "dequeue", "index": 0, "value": value});
    with(state, vec![("items", Value::Array(items)), ("last", last)])
}

/// `sum(ord(c) for c in key)`.
fn char_sum(key: &Value) -> R<i128> {
    let mut total: i128 = 0;
    for c in py_iter(key)? {
        match view(&c) {
            Py::Str(s) if s.chars().count() == 1 => {
                total += s.chars().next().map_or(0, |ch| i128::from(u32::from(ch)));
            }
            Py::Str(s) => {
                return Err(format!(
                    "TypeError: ord() expected a character, but string of length {} found",
                    s.chars().count()
                ));
            }
            other => {
                return Err(format!(
                    "TypeError: ord() expected string of length 1, but {} found",
                    type_name(&other)
                ));
            }
        }
    }
    Ok(total)
}

/// Port of `hash_value` (`server/src/socra_server/domain/structures.py:217`).
///
/// Under `mod` the key itself comes back, whatever its type; any other rule adds code points.
pub fn hash_value(rule: String, key: Value) -> Result<Value, String> {
    if rule == "mod" {
        return Ok(key);
    }
    Ok(int_value(char_sum(&key)?))
}

fn reduce_hash_table(state: &Value, op: &str, args: &Value) -> R<Value> {
    let key = subscript_str(args, "key")?;
    if let Some(problem) = key_problem(state, key)? {
        return Err(serr(&problem));
    }
    let mut buckets: Vec<Vec<Value>> = Vec::new();
    for chain in py_iter(subscript_str(state, "buckets")?)? {
        buckets.push(py_iter(&chain)?);
    }
    let rule = subscript_str(state, "hash")?;
    // After `key_problem`: a `mod` key is an int, any other rule's key is text.
    let hashed: i128 = if is_str(rule, "mod") {
        match view(key) {
            Py::Int(i) => i,
            _ => 0, // INFALLIBLE: key_problem accepted only an int under the mod rule
        }
    } else {
        char_sum(key)?
    };
    let count = i128::try_from(buckets.len()).unwrap_or(0);
    if count == 0 {
        return Err("ZeroDivisionError: integer modulo by zero".into());
    }
    let bucket = usize::try_from(hashed.rem_euclid(count)).unwrap_or(0);
    let hashed_value = int_value(hashed);
    let where_ = buckets[bucket].iter().position(|c| py_eq(c, key));
    let chain_len = buckets[bucket].len();
    if op == "insert" {
        if where_.is_some() {
            return Err(serr(&format!(
                "key {} is already in the hash table",
                show(key)
            )));
        }
        let total: usize = buckets.iter().map(Vec::len).sum();
        if total >= Kind::HashTable.cap() {
            return Err(serr(&format!(
                "the hash table is full ({} keys)",
                Kind::HashTable.cap()
            )));
        }
        buckets[bucket].push(key.clone());
        let last = json!({"op": "insert", "key": key, "hash": hashed_value, "bucket": bucket,
            "position": chain_len, "collision": chain_len > 0});
        return with(
            state,
            vec![("buckets", buckets_value(buckets)), ("last", last)],
        );
    }
    if op == "lookup" {
        let probes = where_.map_or(chain_len, |w| w + 1);
        let last = json!({"op": "lookup", "key": key, "hash": hashed_value, "bucket": bucket,
            "position": where_, "found": where_.is_some(), "probes": probes});
        return with(
            state,
            vec![("buckets", buckets_value(buckets)), ("last", last)],
        );
    }
    let Some(at) = where_ else {
        return Err(serr(&format!("key {} is not in the hash table", show(key))));
    };
    buckets[bucket].remove(at);
    let last =
        json!({"op": "remove", "key": key, "hash": hashed_value, "bucket": bucket, "position": at});
    with(
        state,
        vec![("buckets", buckets_value(buckets)), ("last", last)],
    )
}

fn buckets_value(buckets: Vec<Vec<Value>>) -> Value {
    Value::Array(buckets.into_iter().map(Value::Array).collect())
}

struct Kids {
    left: Value,
    right: Value,
}

impl Kids {
    const fn empty() -> Self {
        Self {
            left: Value::Null,
            right: Value::Null,
        }
    }

    fn side(&mut self, left: bool) -> &mut Value {
        if left {
            &mut self.left
        } else {
            &mut self.right
        }
    }
}

/// `_children`: left and right child keys of each node, from the parent links.
fn children(nodes: &[Value]) -> R<PyMap<Kids>> {
    let mut kids = PyMap::new();
    for n in nodes {
        kids.set(subscript_str(n, "key")?.clone(), Kids::empty())?;
    }
    for node in nodes {
        let parent = subscript_str(node, "parent")?;
        if parent.is_null() {
            continue;
        }
        let key = subscript_str(node, "key")?;
        let at = kids.at(parent)?;
        let left = py_lt(key, parent)?;
        *kids.entries[at].1.side(left) = key.clone();
    }
    Ok(kids)
}

fn walk(
    key: &Value,
    depth: usize,
    kids: &PyMap<Kids>,
    parents: &PyMap<Value>,
    placed: &mut Vec<Value>,
) -> R<()> {
    if key.is_null() {
        return Ok(());
    }
    if depth > WALK_LIMIT {
        return Err("RecursionError: maximum recursion depth exceeded".into());
    }
    let at = kids.at(key)?;
    walk(&kids.entries[at].1.left, depth + 1, kids, parents, placed)?;
    let parent = parents.entries[parents.at(key)?].1.clone();
    placed.push(json!({"key": key, "parent": parent, "depth": depth, "slot": placed.len()}));
    walk(
        &kids.entries[kids.at(key)?].1.right,
        depth + 1,
        kids,
        parents,
        placed,
    )
}

/// `_search`: keys visited from the root while looking for `key`, and whether it was found.
fn search(nodes: &Value, key: &Value) -> R<(Vec<Value>, bool)> {
    if !py_truthy(nodes) {
        return Ok((vec![], false));
    }
    let list = py_iter(nodes)?;
    let kids = children(&list)?;
    let mut root = None;
    for n in &list {
        if subscript_str(n, "parent")?.is_null() {
            root = Some(subscript_str(n, "key")?.clone());
            break;
        }
    }
    let mut current = root.ok_or("StopIteration")?;
    let mut path = Vec::new();
    while !current.is_null() {
        path.push(current.clone());
        if py_eq(key, &current) {
            return Ok((path, true));
        }
        let at = kids.at(&current)?;
        let left = py_lt(key, &current)?;
        let kid = &kids.entries[at].1;
        current = if left {
            kid.left.clone()
        } else {
            kid.right.clone()
        };
    }
    Ok((path, false))
}

fn reduce_tree(state: &Value, op: &str, args: &Value) -> R<Value> {
    let key = subscript_str(args, "key")?;
    if let Some(problem) = key_problem(state, key)? {
        return Err(serr(&problem));
    }
    let nodes = subscript_str(state, "nodes")?;
    let (path, found) = search(nodes, key)?;
    if op == "lookup" {
        let last = json!({"op": "lookup", "key": key, "path": path, "found": found});
        return with(state, vec![("last", last)]);
    }
    if op == "highlight" {
        if !found {
            return Err(serr(&format!("key {} is not in the tree", py_str(key))));
        }
        return with(
            state,
            vec![("last", json!({"op": "highlight", "key": key, "path": path}))],
        );
    }
    if found {
        return Err(serr(&format!("key {} is already in the tree", py_str(key))));
    }
    if py_len(nodes)? >= Kind::Tree.cap() {
        return Err(serr(&format!(
            "the tree is full ({} nodes)",
            Kind::Tree.cap()
        )));
    }
    if path.len() + 1 > MAX_TREE_DEPTH {
        return Err(serr(&format!(
            "inserting {} would make the tree more than {MAX_TREE_DEPTH} levels deep",
            py_str(key)
        )));
    }
    let list = py_iter(nodes)?;
    let mut parents = PyMap::new();
    for n in &list {
        let k = subscript_str(n, "key")?.clone();
        parents.set(k, subscript_str(n, "parent")?.clone())?;
    }
    parents.set(key.clone(), path.last().cloned().unwrap_or(Value::Null))?;
    let mut kids = children(&list)?;
    kids.set(key.clone(), Kids::empty())?;
    if let Some(parent) = path.last() {
        let at = kids.at(parent)?;
        let left = py_lt(key, parent)?;
        *kids.entries[at].1.side(left) = key.clone();
    }
    let root = path.first().unwrap_or(key);
    let mut placed = Vec::new();
    walk(root, 0, &kids, &parents, &mut placed)?;
    let mut full_path = path.clone();
    full_path.push(key.clone());
    let last = json!({"op": "insert", "key": key, "path": full_path});
    with(state, vec![("nodes", Value::Array(placed)), ("last", last)])
}

/// Port of `reduce` (`server/src/socra_server/domain/structures.py:330`).
pub fn reduce(state: Value, op: String, args: Value) -> Result<Value, String> {
    let kind_value = subscript_str(&state, "kind")?;
    if op == "clear" {
        return with(&state, vec![("last", Value::Null)]);
    }
    let kind = Kind::lookup(kind_value)?;
    let supported = kind.operations();
    if !supported.contains(&op.as_str()) {
        return Err(serr(&format!(
            "{} does not support {op}; it supports {}",
            kind.name(),
            supported.join(", ")
        )));
    }
    match kind {
        Kind::Array => reduce_array(&state, &op, &args),
        Kind::Stack => reduce_stack(&state, &op, &args),
        Kind::Queue => reduce_queue(&state, &op, &args),
        Kind::HashTable => reduce_hash_table(&state, &op, &args),
        Kind::Tree => reduce_tree(&state, &op, &args),
    }
}

// ---------------------------------------------------------------------------
// Arguments of an action, as a client writes them
// ---------------------------------------------------------------------------

fn pair(field: &str, message: &str) -> Value {
    json!({"$tuple": [field, message]})
}

fn outcome(args: Map<String, Value>, problems: Vec<Value>) -> Value {
    let args = if problems.is_empty() {
        args
    } else {
        Map::new()
    };
    json!({"$tuple": [Value::Object(args), problems]})
}

/// Port of `parse_args` (`server/src/socra_server/domain/structures.py:344`).
///
/// Returns the Python tuple `(args, problems)` in its marker form.
pub fn parse_args(params: Value, op: String, raw: Value) -> Result<Value, String> {
    let kind = subscript_str(&params, "kind")?;
    if ["pop", "dequeue", "peek", "clear"].contains(&op.as_str()) {
        let empty = raw.is_null() || matches!(view(&raw), Py::Dict(m) if m.is_empty());
        let problems = if empty {
            vec![]
        } else {
            vec![pair("", &format!("{op} takes no params"))]
        };
        return Ok(outcome(Map::new(), problems));
    }
    let tree = is_str(kind, "tree");
    let (needs, allowed): (&str, &[&str]) = match op.as_str() {
        "set" => ("index and params.value", &["index", "value"]),
        "swap" | "compare" => ("indexes", &["indexes"]),
        "highlight" if tree => ("key", &["key"]),
        "highlight" => ("indexes", &["indexes"]),
        "push" | "enqueue" => ("value", &["value"]),
        _ => ("key", &["key"]),
    };
    let Py::Dict(fields) = view(&raw) else {
        return Ok(outcome(
            Map::new(),
            vec![pair("", &format!("{op} needs params.{needs}"))],
        ));
    };
    let mut problems: Vec<Value> = fields
        .keys()
        .filter(|k| !allowed.contains(&k.as_str()))
        .map(|k| pair(k, "unknown field"))
        .collect();
    let mut args = Map::new();
    let missing = Value::Null;
    if allowed.contains(&"index") {
        let index = fields.get("index").unwrap_or(&missing);
        if is_int(index) {
            args.insert("index".into(), index.clone());
        } else {
            problems.push(pair("index", "index must be a whole number"));
        }
    }
    if allowed.contains(&"value") {
        let value = fields.get("value").unwrap_or(&missing);
        match item_problem_value(value) {
            Some(problem) => problems.push(pair("value", &problem)),
            None => {
                args.insert("value".into(), clean(value));
            }
        }
    }
    if allowed.contains(&"indexes") {
        parse_indexes(
            &op,
            fields.get("indexes").unwrap_or(&missing),
            &mut args,
            &mut problems,
        );
    }
    if allowed.contains(&"key") {
        let key = fields.get("key").unwrap_or(&missing);
        match key_problem(&params, key)? {
            Some(problem) => problems.push(pair("key", &problem)),
            None => {
                args.insert("key".into(), clean(key));
            }
        }
    }
    Ok(outcome(args, problems))
}

fn parse_indexes(
    op: &str,
    indexes: &Value,
    args: &mut Map<String, Value>,
    problems: &mut Vec<Value>,
) {
    let exact = op == "swap" || op == "compare";
    let list = match view(indexes) {
        Py::List(l) if l.iter().all(is_int) => Some(l),
        _ => None,
    };
    let len = list.map_or(0, Vec::len);
    let message = if exact && !(list.is_some() && len == 2) {
        Some("indexes must be two whole numbers".to_string())
    } else if exact && list.is_some_and(|l| py_eq(&l[0], &l[1])) {
        Some("indexes must be two different whole numbers".to_string())
    } else if !exact && !(list.is_some() && (1..=MAX_ARRAY_ITEMS).contains(&len)) {
        Some(format!(
            "indexes must list 1 to {MAX_ARRAY_ITEMS} whole numbers"
        ))
    } else if !exact
        && list.is_some_and(|l| (0..l.len()).any(|i| l[..i].iter().any(|p| py_eq(p, &l[i]))))
    {
        Some("indexes must not repeat".to_string())
    } else {
        None
    };
    match (message, list) {
        (Some(text), _) => problems.push(pair("indexes", &text)),
        (None, Some(l)) => {
            args.insert("indexes".into(), Value::Array(l.clone()));
        }
        (None, None) => {} // INFALLIBLE: with no message the indexes are a valid list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_are_whole_numbers_or_short_text() {
        assert_eq!(
            item_problem_value(&json!(10000)).unwrap(),
            "numbers are between -9999 and 9999, got 10000"
        );
        assert_eq!(item_problem_value(&json!(-9999)), None);
        assert_eq!(
            item_problem_value(&json!(true)).unwrap(),
            "a value must be a whole number or text"
        );
        assert_eq!(
            item_problem_value(&json!("  ")).unwrap(),
            "text must not be blank"
        );
        assert_eq!(
            item_problem_value(&json!("a\nb")).unwrap(),
            "text must fit on one line"
        );
        assert_eq!(
            item_problem_value(&json!("xxxxxxxxx")).unwrap(),
            "text holds at most 8 characters, got 9"
        );
        assert_eq!(
            item_problem(json!(1.5)).unwrap().unwrap(),
            "a value must be a whole number or text"
        );
    }

    #[test]
    fn the_smallest_128_bit_int_is_out_of_range_not_an_overflow() {
        let min = json!({"$int": i128::MIN.to_string()});
        assert_eq!(
            item_problem_value(&min).unwrap(),
            format!("numbers are between -9999 and 9999, got {}", i128::MIN)
        );
        let tree = json!({"kind": "tree"});
        assert_eq!(
            key_problem(&tree, &min).unwrap().unwrap(),
            "tree keys must be whole numbers between -9999 and 9999"
        );
    }

    #[test]
    fn python_errors_for_a_state_of_the_wrong_type() {
        let err = |state: Value| reduce(state, "push".into(), json!({})).unwrap_err();
        assert_eq!(err(json!({})), "KeyError: 'kind'");
        assert_eq!(
            err(json!([1])),
            "TypeError: list indices must be integers or slices, not str"
        );
        assert_eq!(
            err(json!("x")),
            "TypeError: string indices must be integers, not 'str'"
        );
        assert_eq!(
            err(json!(null)),
            "TypeError: 'NoneType' object is not subscriptable"
        );
        assert_eq!(
            err(json!(true)),
            "TypeError: 'bool' object is not subscriptable"
        );
        assert_eq!(err(json!({"kind": "heap"})), "KeyError: 'heap'");
        assert_eq!(
            err(json!({"kind": ["a"]})),
            "TypeError: unhashable type: 'list'"
        );
    }

    #[test]
    fn a_stack_pushes_pops_and_refuses_when_empty() {
        let state = initial_state(json!({"kind": "stack", "items": [" a ", 2]})).unwrap();
        assert_eq!(
            state,
            json!({"kind": "stack", "items": ["a", 2], "last": null})
        );
        let pushed = reduce(state, "push".into(), json!({"value": 3})).unwrap();
        assert_eq!(
            pushed["last"],
            json!({"op": "push", "index": 2, "value": 3})
        );
        let empty = json!({"kind": "stack", "items": [], "last": null});
        assert_eq!(
            reduce(empty, "pop".into(), json!({})).unwrap_err(),
            "socra_server.domain.structures.StructureError: cannot pop an empty stack"
        );
    }

    #[test]
    fn hash_table_buckets_follow_floor_modulo() {
        let state =
            initial_state(json!({"kind": "hashTable", "items": [-1, 4], "buckets": 4})).unwrap();
        assert_eq!(state["buckets"], json!([[4], [], [], [-1]]));
        let looked = reduce(state, "lookup".into(), json!({"key": 5})).unwrap();
        assert_eq!(looked["last"]["bucket"], json!(1));
        assert_eq!(looked["last"]["probes"], json!(0));
    }

    #[test]
    fn hash_values_add_code_points_or_use_the_number() {
        assert_eq!(
            hash_value("charSum".into(), json!("ab")).unwrap(),
            json!(195)
        );
        assert_eq!(hash_value("mod".into(), json!("x")).unwrap(), json!("x"));
        assert_eq!(
            hash_value("charSum".into(), json!(5)).unwrap_err(),
            "TypeError: 'int' object is not iterable"
        );
        assert_eq!(
            hash_value("charSum".into(), json!([1])).unwrap_err(),
            "TypeError: ord() expected string of length 1, but int found"
        );
    }

    #[test]
    fn a_tree_lays_out_in_order_and_reports_the_path() {
        let state = initial_state(json!({"kind": "tree", "items": [5, 3, 8]})).unwrap();
        let slots: Vec<_> = state["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["key"].clone())
            .collect();
        assert_eq!(slots, [json!(3), json!(5), json!(8)]);
        let next = reduce(state, "insert".into(), json!({"key": 4})).unwrap();
        assert_eq!(
            next["last"],
            json!({"op": "insert", "key": 4, "path": [5, 3, 4]})
        );
    }

    #[test]
    fn array_operations_check_their_indexes() {
        let state = initial_state(json!({"kind": "array", "items": [1, "b"]})).unwrap();
        let outside = reduce(state.clone(), "swap".into(), json!({"indexes": [0, 2]})).unwrap_err();
        assert!(outside.ends_with("index 2 is outside the array, which has 2 items (valid 0-1)"));
        let mixed = reduce(state, "compare".into(), json!({"indexes": [0, 1]})).unwrap_err();
        assert!(mixed.ends_with("cannot compare 1 with 'b': a number and text"));
    }

    #[test]
    fn parse_args_returns_a_tuple_of_args_and_problems() {
        let params = json!({"kind": "array"});
        let ok = parse_args(
            params.clone(),
            "set".into(),
            json!({"index": 1, "value": " x "}),
        )
        .unwrap();
        assert_eq!(ok, json!({"$tuple": [{"index": 1, "value": "x"}, []]}));
        let bad = parse_args(
            params,
            "swap".into(),
            json!({"indexes": [1, 1], "extra": 0}),
        )
        .unwrap();
        assert_eq!(
            bad,
            json!({"$tuple": [{}, [
                {"$tuple": ["extra", "unknown field"]},
                {"$tuple": ["indexes", "indexes must be two different whole numbers"]}
            ]]})
        );
    }

    #[test]
    fn python_reprs() {
        assert_eq!(py_repr(&json!(1.0)), "1.0");
        assert_eq!(py_repr(&json!(1e21)), "1e+21");
        assert_eq!(py_repr(&json!(1e-7)), "1e-07");
        assert_eq!(py_repr(&json!(0.1)), "0.1");
        assert_eq!(py_repr(&json!("it's")), "\"it's\"");
        assert_eq!(
            py_repr(&json!({"a": [1, null, true]})),
            "{'a': [1, None, True]}"
        );
    }

    #[test]
    fn huge_ints_are_ints_and_sets_and_bytes_iterate() {
        let big = json!({"$int": "1000000000000000000000000000000000000000"});
        assert_eq!(
            item_problem_value(&big).unwrap(),
            "numbers are between -9999 and 9999, got 1000000000000000000000000000000000000000"
        );
        assert_eq!(py_iter(&json!({"$set": ["a", "b"]})).unwrap().len(), 2);
        assert_eq!(
            hash_value("charSum".into(), json!({"$set": ["a", "b"]})).unwrap(),
            json!(195)
        );
        assert_eq!(
            hash_value("charSum".into(), json!({"$bytes": [97, 98]})).unwrap_err(),
            "TypeError: ord() expected string of length 1, but int found"
        );
        assert_eq!(
            initial_state(json!({"kind": "array", "items": {"$set": [1, 2]}})).unwrap()["items"],
            json!([1, 2])
        );
    }
}
