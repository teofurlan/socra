//! Port of `server/src/socra_server/domain/scene_guide.py`: how to author a valid narrated
//! scene, per entry point.
//!
//! Adapted from `rust/domain-rs/src/port/scene_guide.rs` (gate-verified against Python;
//! `domain-rs` is not a dependency, ADR-009). The authoring rules name the language the agent
//! replies in, so they take a [`Language`] (ADR-007); [`scene_guide`] is the wrapper that uses
//! the process language, like Python's import-time constant.
//!
//! // Rust: `AUTHORING`, `ADVICE` and `EXAMPLES` are functions (`authoring`, `advice`,
//! `example`), since the first depends on the language and the others build `serde_json` values.

use serde_json::{Value, json};

use crate::domain::scene::SCENE_GUIDE;
use crate::domain::speech::{Language, language};
use crate::pyfmt::py_str_repr;

pub const TOPICS: [&str; 2] = ["code", "concept"];

/// `AUTHORING`: the rules for every topic.
pub fn authoring(language: Language) -> String {
    format!(
        "Authoring a scene: use 4 to 10 steps, one idea per step. Each say is one or two short \
         spoken sentences in {}, in plain words, with no markdown. Never read \
         code symbol by symbol and never spell out file paths: say the file or function name. \
         Every visual change goes in the cue of the step that talks about it. Show few objects at \
         once and hide what is no longer discussed. Write the whole scene first, then call present. \
         If present returns invalid, fix exactly the reported paths and call present once more; if \
         it is still invalid, explain by voice instead. After present returns completed, do not \
         describe what was on screen.",
        language.name()
    )
}

const ADVICE_CODE: &str = "Topic code (explain a module, a flow or a function in the user's project): read only \
    the files you need first. Show the real code with a code object, only the relevant \
    part, about 30 lines at most and never whole files, and focus the lines each step \
    talks about. Use a diagram for how modules, components or a request move through the \
    project, with 3 to 8 nodes named the way the user knows them. A typical scene opens \
    with the diagram overview, then goes to the key function in code.";

const ADVICE_CONCEPT: &str = "Topic concept (explain a programming concept): use a structure for arrays, stacks, \
    queues, hash tables (collisions) and binary search trees, naming the operations and \
    letting the page compute them. Use a diagram for flows and architectures, a shape for \
    3D bodies, a headline for the one key term, and code only for a short real snippet.";

/// `ADVICE[topic]`; `None` for an unknown topic.
pub fn advice(topic: &str) -> Option<&'static str> {
    match topic {
        "code" => Some(ADVICE_CODE),
        "concept" => Some(ADVICE_CONCEPT),
        _ => None,
    }
}

const HANDLER: &str = "def handle(request):\n    user = authenticate(request)\n    order = load_order(user, request.order_id)\n    total = price(order)\n    save(order, total)\n    return {\"total\": total}\n";

fn code_example() -> Value {
    json!({
        "version": 1,
        "title": "How a request is handled",
        "objects": [
            {
                "id": "flow",
                "primitive": "diagram",
                "params": {
                    "nodes": [
                        {"id": "client", "label": "Client"},
                        {"id": "handler", "label": "Handler"},
                        {"id": "auth", "label": "Auth"},
                        {"id": "db", "label": "Database"},
                    ],
                    "edges": [
                        {"from": "client", "to": "handler"},
                        {"from": "handler", "to": "auth"},
                        {"from": "handler", "to": "db"},
                    ],
                },
            },
            {"id": "src", "primitive": "code", "params": {"code": HANDLER, "language": "python"}, "hidden": true},
        ],
        "steps": [
            {"id": "overview", "say": "A request goes through three parts of the project."},
            {"id": "entry", "say": "It first reaches the handler."},
            {"id": "auth", "say": "The handler asks auth who is calling."},
            {"id": "code", "say": "Here is the handler function."},
            {"id": "load", "say": "It loads the order for that user."},
            {"id": "save", "say": "Then it prices the order and saves it."},
        ],
        "cues": [
            {"at": "entry", "do": [{"object": "flow", "action": "highlight", "params": {"nodes": ["handler"]}}]},
            {"at": "auth", "do": [{"object": "flow", "action": "trace", "params": {"path": ["handler", "auth"]}}]},
            {
                "at": "code",
                "do": [
                    {"object": "flow", "action": "hide"},
                    {"object": "src", "action": "show"},
                    {"object": "src", "action": "focus", "params": {"lines": [1, 2]}},
                ],
            },
            {"at": "load", "do": [{"object": "src", "action": "focus", "params": {"lines": [3, 3]}}]},
            {"at": "save", "do": [{"object": "src", "action": "focus", "params": {"lines": [4, 5]}}]},
        ],
    })
}

fn concept_example() -> Value {
    json!({
        "version": 1,
        "title": "Hash table collisions",
        "objects": [
            {"id": "term", "primitive": "headline", "params": {"text": "Collision"}, "hidden": true},
            {"id": "table", "primitive": "structure", "params": {"kind": "hashTable", "buckets": 4, "hash": "mod"}},
        ],
        "steps": [
            {"id": "intro", "say": "A hash table puts each key in a bucket chosen by a hash."},
            {"id": "first", "say": "Here the hash is the key modulo four, so five goes to bucket one."},
            {"id": "second", "say": "Nine also lands in bucket one."},
            {"id": "term", "say": "Two keys in the same bucket is a collision."},
            {"id": "chain", "say": "The bucket keeps both keys in a chain."},
            {"id": "find", "say": "To find nine, we go to bucket one and walk its chain."},
        ],
        "cues": [
            {"at": "first", "do": [{"object": "table", "action": "insert", "params": {"key": 5}}]},
            {"at": "second", "do": [{"object": "table", "action": "insert", "params": {"key": 9}}]},
            {"at": "term", "do": [{"object": "term", "action": "show"}]},
            {"at": "chain", "do": [{"object": "term", "action": "hide"}, {"object": "table", "action": "insert", "params": {"key": 13}}]},
            {"at": "find", "do": [{"object": "table", "action": "lookup", "params": {"key": 9}}]},
        ],
    })
}

/// `EXAMPLES[topic]`; `None` for an unknown topic.
pub fn example(topic: &str) -> Option<Value> {
    match topic {
        "code" => Some(code_example()),
        "concept" => Some(concept_example()),
        _ => None,
    }
}

/// Rust: the language is an argument (ADR-007); `scene_guide` uses the process language.
/// `scene_guide(topic)` in `language`: the guide for one entry point (rules, advice, format
/// reference and an example scene as compact JSON), or a message naming the valid topics.
pub fn scene_guide_in(language: Language, topic: &str) -> String {
    let valid = TOPICS.join(", ");
    if topic.is_empty() {
        return format!("A topic is required. Valid topics: {valid}.");
    }
    let (Some(advice), Some(example)) = (advice(topic), example(topic)) else {
        return format!(
            "Unknown topic {}. Valid topics: {valid}.",
            py_str_repr(topic)
        );
    };
    // INFALLIBLE: serializing a `Value` with string keys cannot fail.
    let example = serde_json::to_string(&example).expect("a JSON value serializes");
    format!(
        "{}\n\n{advice}\n\nFormat reference: {SCENE_GUIDE}\n\nExample scene:\n{example}",
        authoring(language)
    )
}

/// `scene_guide(topic)` in the process language (`SOCRA_LANGUAGE`, read once).
pub fn scene_guide(topic: &str) -> String {
    scene_guide_in(language(), topic)
}
