//! Port of the constants of `server/src/socra_server/domain/scene.py` that `socra_tools` and
//! `scene_guide` use. The scene parser and the rest of the module stay in Python.
//!
//! `SCENE_GUIDE` comes from `rust/domain-rs/src/port/scene_guide.rs` (gate-verified against
//! Python; `domain-rs` is not a dependency, ADR-009); the two `PRESENT_*` texts are copied from
//! the Python source. `tests/domain_texts.rs` checks all three against Python's values.

pub const PRESENT_PURPOSE: &str =
    "Use to explain something out loud while the page changes what it shows, step by step.";

/// The short description of the present tool; the format itself comes from `scene_guide`.
pub const PRESENT_SUMMARY: &str = concat!(
    "scene is {\"version\": 1, \"title\", \"objects\", \"steps\", \"cues\"}. Call scene_guide first ",
    "(topic code or concept) for the format, the primitives and an example. Blocks until the ",
    "scene ends; the user may pause, repeat, go back, skip or stop meanwhile. Returns completed (steps, note), stopped (step, total), invalid (errors: each ",
    "with path and message; nothing was shown, fix them and call present once more), busy, ",
    "page_disconnected or error (message).",
);

/// How a caller writes a scene; both the MCP tool and the agent-session tool describe it so.
pub const SCENE_GUIDE: &str = concat!(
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
