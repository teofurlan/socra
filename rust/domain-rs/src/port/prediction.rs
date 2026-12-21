//! Port of `server/src/socra_server/domain/prediction.py`.
//!
//! Only `describe` is exported; it reads a `last` dict of any shape, so the Python errors a
//! malformed one raises (`KeyError`, `TypeError`) are reproduced through the helpers of
//! `structures`.

use serde_json::Value;

use super::structures::{
    py_iter, py_str, py_truthy, py_type_name, subscript_int, subscript_str, unpack_count_error,
};

type R<T> = Result<T, String>;

fn shown(value: &Value) -> String {
    match value {
        Value::String(s) => format!("'{s}'"),
        other => py_str(other),
    }
}

/// `last['path'][:-1]`
fn all_but_last(value: &Value) -> R<Value> {
    match value {
        Value::Array(items) => Ok(Value::Array(
            items[..items.len().saturating_sub(1)].to_vec(),
        )),
        Value::String(text) => {
            let mut chars: Vec<char> = text.chars().collect();
            chars.pop();
            Ok(Value::String(chars.into_iter().collect()))
        }
        other => match py_type_name(other) {
            // Slices are hashable since Python 3.12: a dict looks the slice up as a key.
            "dict" => Err("KeyError: slice(None, -1, None)".into()),
            "tuple" | "bytes" => {
                let mut items = py_iter(other)?;
                items.pop();
                Ok(Value::Array(items))
            }
            name => Err(format!("TypeError: '{name}' object is not subscriptable")),
        },
    }
}

fn path(items: &Value) -> R<String> {
    Ok(py_iter(items)?
        .iter()
        .map(shown)
        .collect::<Vec<_>>()
        .join(" -> "))
}

fn has(last: &Value, key: &str) -> bool {
    matches!(last, Value::Object(m) if m.contains_key(key))
}

fn is_op(op: &Value, name: &str) -> bool {
    matches!(op, Value::String(s) if s == name)
}

/// Port of `describe` (`server/src/socra_server/domain/prediction.py:35`).
pub fn describe(last: Value) -> Result<String, String> {
    let get = |key: &str| subscript_str(&last, key);
    let op = get("op")?;
    if is_op(op, "insert") && has(&last, "bucket") {
        let base = format!(
            "Inserted {}: hash {} lands in bucket {}, position {} of its chain",
            shown(get("key")?),
            py_str(get("hash")?),
            py_str(get("bucket")?),
            py_str(get("position")?),
        );
        let tail = if py_truthy(get("collision")?) {
            ", a collision (the bucket already held a key)."
        } else {
            ", no collision."
        };
        return Ok(base + tail);
    }
    if is_op(op, "insert") {
        let key = shown(get("key")?);
        let before = path(&all_but_last(get("path")?)?)?;
        let before = if before.is_empty() {
            "nothing (the tree was empty)".to_string()
        } else {
            before
        };
        return Ok(format!(
            "Inserted {key} after visiting {before}; the path was {}.",
            path(get("path")?)?
        ));
    }
    if is_op(op, "lookup") && has(&last, "bucket") {
        let found = if py_truthy(get("found")?) {
            format!("found at position {}", py_str(get("position")?))
        } else {
            "not found".to_string()
        };
        return Ok(format!(
            "Looked up {}: bucket {}, {found} after {} probe(s).",
            shown(get("key")?),
            py_str(get("bucket")?),
            py_str(get("probes")?),
        ));
    }
    if is_op(op, "lookup") {
        let found = if py_truthy(get("found")?) {
            "found"
        } else {
            "not found"
        };
        let key = shown(get("key")?);
        let walked = path(get("path")?)?;
        let walked = if walked.is_empty() {
            "empty".to_string()
        } else {
            walked
        };
        return Ok(format!("Looked up {key}: {found}; the path was {walked}."));
    }
    if is_op(op, "remove") {
        return Ok(format!(
            "Removed {} from bucket {}, position {}.",
            shown(get("key")?),
            py_str(get("bucket")?),
            py_str(get("position")?),
        ));
    }
    if is_op(op, "highlight") && has(&last, "key") {
        return Ok(format!(
            "Highlighted {}; the path was {}.",
            shown(get("key")?),
            path(get("path")?)?
        ));
    }
    if is_op(op, "highlight") {
        let cells: Vec<String> = py_iter(get("indexes")?)?.iter().map(py_str).collect();
        return Ok(format!("Highlighted cells {}.", cells.join(", ")));
    }
    if is_op(op, "set") {
        return Ok(format!(
            "Set cell {} to {} (it held {}).",
            py_str(get("index")?),
            shown(get("value")?),
            shown(get("previous")?),
        ));
    }
    if is_op(op, "swap") {
        let indexes = get("indexes")?;
        return Ok(format!(
            "Swapped cells {} and {}.",
            py_str(&subscript_int(indexes, 0)?),
            py_str(&subscript_int(indexes, 1)?),
        ));
    }
    if is_op(op, "compare") {
        return compare(&last);
    }
    if is_op(op, "push") || is_op(op, "enqueue") {
        let verb = if is_op(op, "push") {
            "Pushed"
        } else {
            "Enqueued"
        };
        return Ok(format!(
            "{verb} {} at cell {}.",
            shown(get("value")?),
            py_str(get("index")?)
        ));
    }
    if is_op(op, "pop") || is_op(op, "dequeue") {
        let verb = if is_op(op, "pop") {
            "Popped"
        } else {
            "Dequeued"
        };
        return Ok(format!(
            "{verb} {} from cell {}.",
            shown(get("value")?),
            py_str(get("index")?)
        ));
    }
    if is_op(op, "peek") {
        return Ok(format!(
            "Peeked at {} in cell {}; nothing was removed.",
            shown(get("value")?),
            py_str(get("index")?)
        ));
    }
    Ok(format!("Applied {}.", py_str(op)))
}

/// The `compare` branch: `i, j = last["indexes"]`, then the verdict.
fn compare(last: &Value) -> R<String> {
    let indexes = subscript_str(last, "indexes")?;
    let Ok(unpacked) = py_iter(indexes) else {
        return Err(format!(
            "TypeError: cannot unpack non-iterable {} object",
            py_type_name(indexes)
        ));
    };
    let [i, j] = unpacked.as_slice() else {
        return Err(unpack_count_error(indexes, unpacked.len()));
    };
    let result = subscript_str(last, "result")?;
    let (i, j) = (py_str(i), py_str(j));
    if is_op(result, "equal") {
        return Ok(format!("Compared cells {i} and {j}: they are equal."));
    }
    Ok(format!(
        "Compared cells {i} and {j}: cell {i} is {} than cell {j}.",
        py_str(result)
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::describe;

    #[test]
    fn hash_table_insert_names_the_bucket_and_the_collision() {
        let last = json!({"op": "insert", "key": 9, "hash": 9, "bucket": 1, "position": 1, "collision": true});
        assert_eq!(
            describe(last).unwrap(),
            "Inserted 9: hash 9 lands in bucket 1, position 1 of its chain, a collision (the bucket already held a key)."
        );
    }

    #[test]
    fn tree_insert_into_an_empty_tree_visits_nothing() {
        let last = json!({"op": "insert", "key": 5, "path": [5]});
        assert_eq!(
            describe(last).unwrap(),
            "Inserted 5 after visiting nothing (the tree was empty); the path was 5."
        );
    }

    #[test]
    fn text_values_are_quoted_and_compare_reads_the_verdict() {
        let set = json!({"op": "set", "index": 0, "value": "b", "previous": "a"});
        assert_eq!(describe(set).unwrap(), "Set cell 0 to 'b' (it held 'a').");
        let compare = json!({"op": "compare", "indexes": [0, 1], "result": "less"});
        assert_eq!(
            describe(compare).unwrap(),
            "Compared cells 0 and 1: cell 0 is less than cell 1."
        );
        assert_eq!(describe(json!({"op": "clear"})).unwrap(), "Applied clear.");
    }

    #[test]
    fn malformed_last_values_raise_what_python_raises() {
        assert_eq!(describe(json!({})).unwrap_err(), "KeyError: 'op'");
        assert_eq!(
            describe(json!([1])).unwrap_err(),
            "TypeError: list indices must be integers or slices, not str"
        );
        assert_eq!(
            describe(json!(null)).unwrap_err(),
            "TypeError: 'NoneType' object is not subscriptable"
        );
        assert_eq!(
            describe(json!({"op": "swap", "indexes": 4})).unwrap_err(),
            "TypeError: 'int' object is not subscriptable"
        );
    }

    #[test]
    fn odd_shapes_raise_what_python_raises() {
        let err = |last| describe(last).unwrap_err();
        assert_eq!(
            err(json!({"op": "swap", "indexes": {"0": 1, "1": 2}})),
            "KeyError: 0"
        );
        assert_eq!(
            err(json!({"op": "insert", "key": 5, "path": {"a": 1}})),
            "KeyError: slice(None, -1, None)"
        );
        assert_eq!(
            err(json!({"op": "compare", "indexes": [0, 1, 2], "result": "less"})),
            "ValueError: too many values to unpack (expected 2, got 3)"
        );
        assert_eq!(
            err(json!({"op": "compare", "indexes": {"$set": [0, 1, 2]}, "result": "less"})),
            "ValueError: too many values to unpack (expected 2)"
        );
        let tuple = describe(json!({"op": "insert", "key": 5, "path": {"$tuple": [3, 5]}}));
        assert_eq!(
            tuple.unwrap(),
            "Inserted 5 after visiting 3; the path was 3 -> 5."
        );
        let zero = describe(
            json!({"op": "insert", "bucket": 1, "key": 1, "hash": 1, "position": 0, "collision": {"$num": "-0"}}),
        );
        assert!(zero.unwrap().ends_with(", no collision."));
        let empty = describe(
            json!({"op": "insert", "bucket": 1, "key": 1, "hash": 1, "position": 0, "collision": {"$tuple": []}}),
        );
        assert!(empty.unwrap().ends_with(", no collision."));
    }
}
