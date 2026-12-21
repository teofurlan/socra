//! Port of `server/src/socra_server/domain/scene_guide.py`.

use serde_json::{Value, json};

use super::pyrepr::py_repr;
use super::speech::speech_language_name;

const TOPICS: [&str; 2] = ["code", "concept"];

const SCENE_GUIDE: &str = concat!(
    "scene is {\"version\": 1, \"title\", \"objects\", \"steps\", \"cues\"}: objects [{\"id\", \"primitive\", ",
    "\"params\", \"hidden\"?}] are what can be shown (primitive \"code\": params {\"code\", ",
    "\"language\"?}; primitive \"headline\": params {\"text\"}, a title or key term of at most 24 ",
    "characters on one line, drawn large with the page's particles; the page shows the first ",
    "visible headline; primitive \"shape\": params {\"shape\", \"wireframe\"?}, a 3D solid assembled ",
    "by the particles, in the state palette's colours). Use shape to show a body (cube, ",
    "cylinder, cone, sphere, torus); a visible shape takes the stage over a headline, so the ",
    "headline is not drawn while it is visible. Use a headline only for one key concept worth ",
    "highlighting, not as a caption for every step. Never draw figures as ASCII art in a code ",
    "block; code blocks are for real code. primitive \"diagram\": params {\"nodes\": [{\"id\", ",
    "\"label\", \"group\"?}], \"edges\": [{\"from\", \"to\", \"label\"?, \"hidden\"?}], \"direction\"?: \"LR\" ",
    "(default) or \"TB\"}, boxes and arrows laid out by the page: you never provide coordinates. ",
    "Use a diagram for call flows, request paths and system designs, with at most 25 nodes (3 to ",
    "15 read best); not for data structures. Edges are directed and join two different nodes. A ",
    "diagram supports highlight {\"nodes\": [ids]} and dim {\"nodes\": [ids]} (each replaces the ",
    "previous set), reveal {\"from\", \"to\"} to draw an edge declared hidden, trace {\"path\": [node ",
    "ids]} to animate along existing edges in order (each pair must be an edge, in its ",
    "direction), annotate {\"node\", \"text\"} and clear (drops highlight, dim, trace and notes). ",
    "primitive \"structure\": params {\"kind\": \"array\"|\"stack\"|\"queue\"|\"hashTable\"|\"tree\", ",
    "\"items\"?: the initial contents (whole numbers, or text of at most 8 characters; a tree and ",
    "a mod hash table take whole numbers), \"buckets\"?: 2 to 8 and \"hash\"?: \"mod\" (default, ",
    "whole-number keys) or \"charSum\" (text keys) for a hashTable}. Use a structure to teach ",
    "arrays, stacks, queues, hash tables (collisions are chained) and binary search trees; not ",
    "for general graphs or system flows (use a diagram). You name the operations and the page ",
    "computes the result: never compute or draw bucket indexes, positions or paths yourself. ",
    "Actions by kind: array set {\"index\", \"value\"}, swap {\"indexes\": [i, j]}, compare ",
    "{\"indexes\": [i, j]}, highlight {\"indexes\": [..]}; stack push {\"value\"}, pop, peek; queue ",
    "enqueue {\"value\"}, dequeue, peek; hashTable insert {\"key\"}, lookup {\"key\"}, remove {\"key\"}; ",
    "tree insert {\"key\"}, lookup {\"key\"}, highlight {\"key\"}; clear drops the mark of the last ",
    "operation. Operations are simulated in step order and an impossible one is rejected (pop on ",
    "an empty stack, an index out of range, removing a missing key); a lookup of a missing key ",
    "is allowed and shows not found. Limits: 12 items (10 in a stack or queue), 5 tree levels. ",
    "Narration belongs inside the steps: after present returns, do not describe what is on ",
    "screen (the last step stays up until you call clear_scene). steps [{\"id\", \"say\"}] are ",
    "spoken in order, each on its own; cues [{\"at\": step id, \"do\": [{\"object\": id, \"action\", ",
    "\"params\"?}]}] change the picture when that step starts. Every primitive supports show and ",
    "hide; code also supports focus {\"lines\": [start, end]} (1-based, inclusive) and clear, ",
    "which the page also marks with particles; headline supports set {\"text\"} to change its ",
    "words; shape supports rotate {\"rx\"?, \"ry\"?, \"rz\"?}, reset, and set {\"shape\"?, ",
    "\"wireframe\"?}. A step without a cue keeps the previous picture. Limits: 60 steps, 16 ",
    "objects, one cue per step, 16 actions per cue. Blocks until the scene ends; the user may ",
    "pause, repeat, go back, skip or stop meanwhile. Returns completed (steps, note), stopped ",
    "(step, total), invalid (errors: each with path and message; nothing was shown, fix them and ",
    "call again), busy, page_disconnected or error (message).",
);

fn authoring() -> String {
    format!(
        "Authoring a scene: use 4 to 10 steps, one idea per step. Each say is one or two short \
         spoken sentences in {}, in plain words, with no markdown. Never read \
         code symbol by symbol and never spell out file paths: say the file or function name. \
         Every visual change goes in the cue of the step that talks about it. Show few objects at \
         once and hide what is no longer discussed. Write the whole scene first, then call present. \
         If present returns invalid, fix exactly the reported paths and call present once more; if \
         it is still invalid, explain by voice instead. After present returns completed, do not \
         describe what was on screen.",
        speech_language_name()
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

/// Port of `scene_guide` (`server/src/socra_server/domain/scene_guide.py:128`).
pub fn scene_guide(topic: String) -> Result<String, String> {
    let valid = TOPICS.join(", ");
    if topic.is_empty() {
        return Ok(format!("A topic is required. Valid topics: {valid}."));
    }
    let (advice, example) = match topic.as_str() {
        "code" => (ADVICE_CODE, code_example()),
        "concept" => (ADVICE_CONCEPT, concept_example()),
        _ => {
            return Ok(format!(
                "Unknown topic {}. Valid topics: {valid}.",
                py_repr(&topic)
            ));
        }
    };
    let example = serde_json::to_string(&example).map_err(|e| format!("ValueError: {e}"))?;
    Ok(format!(
        "{}\n\n{advice}\n\nFormat reference: {SCENE_GUIDE}\n\nExample scene:\n{example}",
        authoring()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_unknown_topics_name_the_valid_ones() {
        assert_eq!(
            scene_guide(String::new()).unwrap(),
            "A topic is required. Valid topics: code, concept."
        );
        assert_eq!(
            scene_guide("it's".into()).unwrap(),
            "Unknown topic \"it's\". Valid topics: code, concept."
        );
    }

    #[test]
    fn a_known_topic_ends_with_its_compact_example() {
        let text = scene_guide("concept".into()).unwrap();
        assert!(text.starts_with("Authoring a scene: use 4 to 10 steps"));
        assert!(
            text.contains("\n\nExample scene:\n{\"version\":1,\"title\":\"Hash table collisions\"")
        );
    }
}
