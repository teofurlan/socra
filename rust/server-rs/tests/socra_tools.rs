//! Tests of `socra_tools`.
//!
//! 1. Translations of `server/tests/test_socra_tools.py` (same names, without `test_`), plus the
//!    tests of other files whose subject is `socra_tools`, `CallbackToolbox`, `TOOL_SPECS`,
//!    `specs_for` or the mode catalogue and need nothing from a later wave beyond fakes:
//!    - `test_deck_exam_mode.py`: `only_exam_mode_offers_the_deck_tools_and_tells_how_to_use_them`,
//!      `a_toolbox_without_decks_says_they_are_unavailable`,
//!      `the_exam_prompt_and_tool_specs_cover_lost_pictures_and_attempts`,
//!      `the_deck_exam_prompt_tells_the_agent_to_pass_the_attempt_with_a_skip`, and
//!      `a_skip_whose_attempt_is_not_a_number_is_refused` (Python builds an `AgentApp` and a real
//!      `DeckSession`; the refusal comes before the deck is reached, so a `CallbackToolbox` with a
//!      deck fake that fails when called is enough).
//!    - `test_deck_review.py`: `the_tool_specs_and_the_exam_prompt_describe_review_and_cram`.
//!    - `test_agent_scene.py`: `mentor_and_exam_offer_present` and
//!      `the_present_tool_passes_the_scene_to_the_toolbox`.
//!
//!    Not translated, with the reason: every other test in `test_deck_exam_mode.py`,
//!    `test_deck_review.py` and `test_agent_scene.py` that touches a toolbox runs the real
//!    `AgentApp`, `DeckSession`, `DeckStore`, `.apkg` builder or the scene runner (later waves);
//!    among them `test_start_deck_tool_takes_mode_and_new_limit` and
//!    `test_point_at_without_targets_is_an_error_and_sends_nothing`, whose handler coercion
//!    (`new_limit="junk"`, a missing `targets`) the handler matrix below pins against Python.
//!    The `test_modes.py` and `test_scene_guide.py` tests are in `domain_texts.rs`.
//! 2. The tests of `domain_texts.rs`'s subject that need the specs of this module: every spec
//!    against `tool_specs.json` (`generate_tool_specs.py`), and the `scene_guide` tool and `switch_mode`
//!    spec of `test_modes.py` and `test_scene_guide.py`.
//!
//! `pyfmt` is in `pyfmt.rs`; the replays of Python's handler matrix and `CallbackToolbox` cases are in
//! `socra_tools_matrix.rs`. No test reads `SOCRA_LANGUAGE`.

mod common;

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use serde_json::{Value, json};
use server_rs::domain::modes::{Mode, SCENE_GUIDE_TOOL, get_mode_in, mode_catalogue};
use server_rs::domain::scene::{PRESENT_SUMMARY, SCENE_GUIDE};
use server_rs::domain::scene_guide::{TOPICS, scene_guide_in};
use server_rs::domain::speech::Language;
use server_rs::ports::{BoxError, SocraToolbox};
use server_rs::socra_tools::{
    CallbackToolbox, DeckTools, ToolSpec, callback, specs_for, specs_in, tool_specs, tool_specs_in,
};

fn specs() -> &'static [ToolSpec] {
    static SPECS: OnceLock<Vec<ToolSpec>> = OnceLock::new();
    SPECS.get_or_init(|| tool_specs_in(Language::En))
}

fn spec(name: &str) -> &'static ToolSpec {
    specs().iter().find(|s| s.id == name).expect("a spec")
}

fn mode(id: &str) -> Mode {
    get_mode_in(Language::En, id).expect("a known mode")
}

use common::{Fake, Seen, hit, logging, object, run};

const TOOL_SPECS_FIXTURE: &str = include_str!("fixtures/tool_specs.json");

// --- test_socra_tools.py ------------------------------------------------------------------------------

#[test]
fn specs_for_a_mode_are_exactly_the_tools_it_lists() {
    let ids = |mode: &Mode| -> Vec<&'static str> {
        specs_in(specs(), mode).iter().map(|s| s.id).collect()
    };
    assert_eq!(
        ids(&mode("mentor")),
        [
            "switch_mode",
            "search_transcript",
            "record_exam_result",
            "scene_guide",
            "present",
            "clear_scene",
            "point_at",
            "show_result",
            "replay_step",
        ]
    );
    let exam: BTreeSet<&str> = ids(&mode("exam")).into_iter().collect();
    let expected: BTreeSet<&str> = [
        "switch_mode",
        "search_transcript",
        "record_exam_result",
        "scene_guide",
        "present",
        "clear_scene",
        "point_at",
        "show_result",
        "replay_step",
        "import_deck",
        "start_deck",
        "next_card",
    ]
    .into();
    assert_eq!(exam, expected);
}

#[tokio::test]
async fn clear_scene_takes_no_arguments_and_calls_the_toolbox() {
    // S4
    let toolbox = Fake::pytest(vec![]);

    let spec = spec("clear_scene");

    assert_eq!(spec.schema, json!({"type": "object", "properties": {}}));
    assert!(
        spec.description.to_lowercase().contains("removes") && spec.description.contains("screen")
    );
    assert_eq!(run(spec, &toolbox, json!({})).await, "cleared");
    assert_eq!(toolbox.calls(), [json!(["clear_scene"])]);
}

#[test]
fn record_exam_result_covers_exam_and_check_answers() {
    // S3
    assert!(spec("record_exam_result").description.contains("check"));
}

#[test]
fn every_spec_has_a_description_and_an_object_schema() {
    for spec in specs() {
        assert!(!spec.description.is_empty());
        assert_eq!(spec.schema["type"], "object");
    }
}

#[tokio::test]
async fn switch_mode_passes_the_mode_to_the_toolbox() {
    let toolbox = Fake::pytest(vec![]);

    let text = run(spec("switch_mode"), &toolbox, json!({"mode": "exam"})).await;

    assert_eq!(toolbox.calls(), [json!(["switch_mode", "exam"])]);
    assert_eq!(text, "asked");
}

#[tokio::test]
async fn record_exam_result_validates_the_verdict_before_recording() {
    let toolbox = Fake::pytest(vec![]);

    let bad = run(
        spec("record_exam_result"),
        &toolbox,
        json!({"question": "Q", "verdict": "great"}),
    )
    .await;
    let good = run(
        spec("record_exam_result"),
        &toolbox,
        json!({"question": "Q", "verdict": "partial", "note": "n"}),
    )
    .await;

    assert!(bad.contains("correct, partial or incorrect"));
    assert_eq!(
        toolbox.calls(),
        [json!(["record_exam_result", "Q", "partial", "n", "", null])]
    );
    assert_eq!(good, "recorded");
}

#[tokio::test]
async fn search_transcript_formats_hits_and_defaults_the_limit() {
    let toolbox = Fake::pytest(vec![hit(3, "agent", "we chose Auth0")]);

    let text = run(
        spec("search_transcript"),
        &toolbox,
        json!({"query": "auth"}),
    )
    .await;

    assert_eq!(toolbox.calls(), [json!(["search_transcript", "auth", 5])]);
    assert!(text.contains("turn 3 (agent): we chose Auth0"));
}

#[tokio::test]
async fn search_transcript_says_so_when_nothing_matches() {
    let text = run(
        spec("search_transcript"),
        &Fake::pytest(vec![]),
        json!({"query": "x"}),
    )
    .await;

    assert!(text.contains("No matches"));
}

#[tokio::test]
async fn callback_toolbox_delegates_to_its_callbacks() {
    let seen: Seen = Arc::default();
    let toolbox = CallbackToolbox::new(
        logging(&seen, |target: String| json!(target), "ok".to_string()),
        logging(
            &seen,
            |(q, v, n): (String, String, String)| json!([q, v, n]),
            "ok".to_string(),
        ),
        logging(
            &seen,
            |(query, limit): (String, i64)| json!([query, limit]),
            Vec::<Value>::new(),
        ),
        // `play` logs nothing in the Python test.
        callback(|_scene: Value| async { Ok::<String, BoxError>(String::new()) }),
        logging(&seen, |(): ()| json!("clear"), "ok".to_string()),
        logging(
            &seen,
            |targets: Value| json!(["point", targets]),
            "ok".to_string(),
        ),
        logging(&seen, |args: Value| json!(["show", args]), "ok".to_string()),
        logging(
            &seen,
            |step: Value| json!(["replay", step]),
            "ok".to_string(),
        ),
    );

    toolbox.switch_mode("mentor").await.expect("ok");
    toolbox
        .record_exam_result("Q", "correct", "", "", None)
        .await
        .expect("ok");
    toolbox.search_transcript("q", 2).await.expect("ok");
    toolbox.clear_scene().await.expect("ok");
    toolbox.point_at(&json!([])).await.expect("ok");
    toolbox
        .show_result(&json!({"object": "t"}))
        .await
        .expect("ok");
    toolbox.replay_step(&json!("s")).await.expect("ok");

    assert_eq!(
        *seen.lock().expect("not poisoned"),
        [
            json!("mentor"),
            json!(["Q", "correct", ""]),
            json!(["q", 2]),
            json!("clear"),
            json!(["point", []]),
            json!(["show", {"object": "t"}]),
            json!(["replay", "s"]),
        ]
    );
}

#[tokio::test]
async fn point_at_passes_the_targets_to_the_toolbox() {
    // S5
    let toolbox = Fake::pytest(vec![]);
    let spec = spec("point_at");

    assert_eq!(
        run(
            spec,
            &toolbox,
            json!({"targets": [{"object": "src", "lines": [1, 2]}]})
        )
        .await,
        "pointed"
    );
    assert_eq!(run(spec, &toolbox, json!({})).await, "pointed");
    assert_eq!(
        toolbox.calls(),
        [
            json!(["point_at", [{"object": "src", "lines": [1, 2]}]]),
            json!(["point_at", null]),
        ]
    );
}

#[test]
fn point_at_schema_and_description_teach_targets_and_part_ids() {
    // S5, S6, S10
    let spec = spec("point_at");
    let target = &spec.schema["properties"]["targets"]["items"]["properties"];

    assert!(spec.schema["type"] == "object" && spec.schema["properties"].get("targets").is_some());
    let keys: BTreeSet<&str> = target
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, BTreeSet::from(["object", "part", "lines"]));
    assert!(target["lines"]["minItems"] == 2 && target["lines"]["maxItems"] == 2);
    for word in [
        "right before",
        "cell:",
        "bucket:",
        "entry:",
        "node:",
        "lines",
        "empty",
    ] {
        assert!(spec.description.contains(word), "{word}");
    }
}

#[tokio::test]
async fn show_result_passes_object_and_op_to_the_toolbox() {
    // S7
    let toolbox = Fake::pytest(vec![]);
    let spec = spec("show_result");
    let op = json!({"action": "insert", "params": {"key": 7}});

    assert_eq!(
        run(spec, &toolbox, json!({"object": "ht", "op": op})).await,
        "shown"
    );
    assert_eq!(
        toolbox.calls(),
        [json!(["show_result", {"object": "ht", "op": op}])]
    );
}

#[test]
fn show_result_schema_and_description_teach_the_prediction_flow() {
    // S7, S10
    let spec = spec("show_result");

    assert_eq!(spec.schema["required"], json!(["object", "op"]));
    let keys: BTreeSet<&str> = spec.schema["properties"]
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, BTreeSet::from(["object", "op"]));
    for word in ["prediction", "answer", "insert", "outcome"] {
        assert!(spec.description.contains(word), "{word}");
    }
}

#[tokio::test]
async fn replay_step_passes_its_arguments_to_the_toolbox() {
    // S8, S11
    let toolbox = Fake::pytest(vec![]);
    let spec = spec("replay_step");
    let args = json!({"step": "sum", "say": "New words.", "targets": [{"object": "src"}]});

    assert_eq!(run(spec, &toolbox, args.clone()).await, "replayed");
    assert_eq!(toolbox.calls(), [json!(["replay_step", args])]);
}

#[test]
fn replay_step_schema_and_description_teach_when_to_replay() {
    // S8, S10
    let spec = spec("replay_step");

    assert_eq!(spec.schema["required"], json!(["step", "say"]));
    let keys: BTreeSet<&str> = spec.schema["properties"]
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, BTreeSet::from(["step", "say", "targets"]));
    for word in ["accepts", "step", "again", "NEW", "original", "targets"] {
        assert!(spec.description.contains(word), "{word}");
    }
}

// --- tests of other files whose subject is socra_tools ------------------------------------------------

#[test]
fn only_exam_mode_offers_the_deck_tools_and_tells_how_to_use_them() {
    // test_deck_exam_mode.py
    let exam = mode("exam");
    let deck_tools = ["import_deck", "start_deck", "next_card"];

    assert!(deck_tools.iter().all(|tool| exam.tools.contains(*tool)));
    for other in ["mentor", "agent"] {
        assert!(
            !deck_tools
                .iter()
                .any(|tool| mode(other).tools.contains(*tool))
        );
    }
    assert!(exam.instructions.contains("import_deck") && exam.instructions.contains("next_card"));
}

/// A `CallbackToolbox` whose callbacks all answer "ok".
fn noop_toolbox() -> CallbackToolbox {
    CallbackToolbox::new(
        callback(|_: String| async { Ok::<String, BoxError>("ok".into()) }),
        callback(|_: (String, String, String)| async { Ok::<String, BoxError>("ok".into()) }),
        callback(|_: (String, i64)| async { Ok::<Vec<Value>, BoxError>(vec![]) }),
        callback(|_: Value| async { Ok::<String, BoxError>("ok".into()) }),
        callback(|_: ()| async { Ok::<String, BoxError>("ok".into()) }),
        callback(|_: Value| async { Ok::<String, BoxError>("ok".into()) }),
        callback(|_: Value| async { Ok::<String, BoxError>("ok".into()) }),
        callback(|_: Value| async { Ok::<String, BoxError>("ok".into()) }),
    )
}

#[tokio::test]
async fn a_toolbox_without_decks_says_they_are_unavailable() {
    // test_deck_exam_mode.py
    let toolbox = noop_toolbox();

    assert_eq!(
        toolbox.next_card(false, None).await.expect("ok"),
        "Decks are not available in this session."
    );
    assert_eq!(
        toolbox
            .record_exam_result("q", "correct", "", "1", None)
            .await
            .expect("ok"),
        "ok Decks are not available in this session."
    );
}

#[test]
fn the_exam_prompt_and_tool_specs_cover_lost_pictures_and_attempts() {
    // test_deck_exam_mode.py
    let text = mode("exam").instructions;
    let spec = spec("record_exam_result");

    assert!(
        text.contains("question_missing_images")
            && text.contains("answer_needs_picture")
            && text.contains("attempt")
    );
    assert_eq!(spec.schema["properties"]["attempt"]["type"], "integer");
}

#[test]
fn the_deck_exam_prompt_tells_the_agent_to_pass_the_attempt_with_a_skip() {
    // test_deck_exam_mode.py
    assert!(
        mode("exam")
            .instructions
            .contains("skip true and the card's attempt")
    );
}

/// A deck session that fails the test when it is reached.
struct UnreachableDecks;

#[async_trait]
impl DeckTools for UnreachableDecks {
    async fn grade(
        &self,
        _card: &str,
        _verdict: &str,
        _attempt: Option<i64>,
    ) -> Result<(bool, String), BoxError> {
        panic!("the deck session was reached")
    }
    async fn import_deck(&self, _path: &str) -> Result<String, BoxError> {
        panic!("the deck session was reached")
    }
    async fn start_deck(
        &self,
        _deck: &str,
        _subdeck: &str,
        _mode: &str,
        _limit: i64,
    ) -> Result<String, BoxError> {
        panic!("the deck session was reached")
    }
    async fn next_card(&self, _skip: bool, _attempt: Option<i64>) -> Result<String, BoxError> {
        panic!("the deck session was reached")
    }
}

#[tokio::test]
async fn a_skip_whose_attempt_is_not_a_number_is_refused() {
    // test_deck_exam_mode.py
    let toolbox = noop_toolbox().with_decks(Arc::new(UnreachableDecks));

    let reply = run(
        spec("next_card"),
        &toolbox,
        json!({"skip": true, "attempt": "soon"}),
    )
    .await;

    assert!(reply.contains("whole number"));
}

#[test]
fn the_tool_specs_and_the_exam_prompt_describe_review_and_cram() {
    // test_deck_review.py
    let start = spec("start_deck");
    let draw = spec("next_card");
    let properties = &start.schema["properties"];
    let prompt = mode("exam").instructions;

    assert_eq!(properties["mode"]["enum"], json!(["review", "cram"]));
    assert_eq!(properties["new_limit"]["type"], "integer");
    assert!(start.description.contains("nothing_due") && draw.description.contains("due_tomorrow"));
    assert!(
        prompt.contains("nothing_due")
            && prompt.contains("cram")
            && prompt.contains("due tomorrow")
    );
}

#[test]
fn mentor_and_exam_offer_present() {
    // test_agent_scene.py
    assert!(mode("mentor").tools.contains("present") && mode("exam").tools.contains("present"));
    assert!(
        specs_in(specs(), &mode("mentor"))
            .iter()
            .any(|spec| spec.id == "present")
    );
}

#[tokio::test]
async fn the_present_tool_passes_the_scene_to_the_toolbox() {
    // test_agent_scene.py
    let scene = json!({"version": 1, "title": "Adding"});
    let seen: Seen = Arc::default();
    let toolbox = CallbackToolbox::new(
        callback(|_: String| async { Ok::<String, BoxError>(String::new()) }),
        callback(|_: (String, String, String)| async { Ok::<String, BoxError>(String::new()) }),
        callback(|_: (String, i64)| async { Ok::<Vec<Value>, BoxError>(vec![]) }),
        logging(&seen, |scene: Value| scene, "played".to_string()),
        callback(|_: ()| async { Ok::<String, BoxError>(String::new()) }),
        callback(|_: Value| async { Ok::<String, BoxError>(String::new()) }),
        callback(|_: Value| async { Ok::<String, BoxError>(String::new()) }),
        callback(|_: Value| async { Ok::<String, BoxError>(String::new()) }),
    );
    let spec = specs_in(specs(), &mode("mentor"))
        .into_iter()
        .find(|s| s.id == "present")
        .expect("a spec");

    assert_eq!(spec.schema["required"], json!(["scene"]));
    assert_eq!(run(spec, &toolbox, json!({"scene": scene})).await, "played");
    assert_eq!(*seen.lock().expect("not poisoned"), [scene]);
}

// --- Rust-only: what the port adds ---------------------------------------------------------------------

#[test]
fn the_process_language_catalogue_has_the_twelve_specs_in_python_order() {
    let ids: Vec<&str> = tool_specs().iter().map(|s| s.id).collect();
    assert_eq!(
        ids,
        [
            "switch_mode",
            "search_transcript",
            "record_exam_result",
            "scene_guide",
            "present",
            "clear_scene",
            "point_at",
            "show_result",
            "replay_step",
            "import_deck",
            "start_deck",
            "next_card",
        ]
    );
    let in_mentor: Vec<&str> = specs_for(&mode("mentor")).iter().map(|s| s.id).collect();
    assert_eq!(in_mentor.len(), 9);
}

#[tokio::test]
async fn a_toolbox_error_propagates_from_every_handler() {
    let toolbox = Fake::failing();
    let cases = [
        ("switch_mode", json!({"mode": "exam"})),
        ("search_transcript", json!({"query": "x"})),
        (
            "record_exam_result",
            json!({"question": "Q", "verdict": "correct"}),
        ),
        (
            "record_exam_result",
            json!({"question": "Q", "verdict": "correct", "card": "c"}),
        ),
        ("present", json!({"scene": {}})),
        ("clear_scene", json!({})),
        ("point_at", json!({})),
        ("show_result", json!({})),
        ("replay_step", json!({})),
        ("import_deck", json!({"path": "p"})),
        ("start_deck", json!({"deck": "d"})),
        ("next_card", json!({})),
        ("next_card", json!({"skip": true})),
    ];
    for (id, args) in cases {
        let error = spec(id).call(&toolbox, &object(args)).await.expect_err(id);
        assert!(
            error.to_string().starts_with("the toolbox failed in "),
            "{id}: {error}"
        );
    }
}

#[tokio::test]
async fn the_scene_guide_handler_answers_in_the_catalogue_language() {
    let toolbox = Fake::pytest(vec![]);
    for language in Language::ALL {
        let specs = tool_specs_in(language);
        let spec = specs
            .iter()
            .find(|s| s.id == "scene_guide")
            .expect("a spec");
        let text = spec
            .call(&toolbox, &object(json!({"topic": "code"})))
            .await
            .expect("ok");
        assert!(text.contains(&format!("spoken sentences in {},", language.name())));
    }
    assert!(toolbox.calls().is_empty());
}

#[tokio::test]
async fn a_hit_without_a_field_is_an_error() {
    let toolbox = Fake::pytest(vec![json!({"turn": 1, "role": "user"})]);

    let error = spec("search_transcript")
        .call(&toolbox, &object(json!({"query": "x"})))
        .await
        .expect_err("a missing snippet");

    assert_eq!(error.to_string(), "a transcript hit has no field 'snippet'");
}

#[tokio::test]
async fn the_card_is_stripped_with_pythons_whitespace_set() {
    // U+001C is whitespace to Python's `str.strip` and not to `char::is_whitespace`.
    let toolbox = Fake::pytest(vec![]);

    run(
        spec("record_exam_result"),
        &toolbox,
        json!({"question": "Q", "verdict": "correct", "card": "\u{1c}c1\u{1f}"}),
    )
    .await;
    run(
        spec("record_exam_result"),
        &toolbox,
        json!({"question": "Q", "verdict": "correct", "card": "\u{1c}"}),
    )
    .await;

    assert_eq!(
        toolbox.calls(),
        [
            json!(["record_exam_result", "Q", "correct", "", "c1", null]),
            json!(["record_exam_result", "Q", "correct", "", "", null]),
        ]
    );
}

// --- tests of domain_texts.rs's subject that need the specs ---------------------------------------------

const MISSING_TOPIC: &str = "A topic is required. Valid topics: code, concept.";

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key]
        .as_str()
        .unwrap_or_else(|| panic!("{key} is a string"))
}

fn guide(topic: &str) -> String {
    scene_guide_in(Language::En, topic)
}

/// `ExplodingToolbox`: any call is a test failure.
struct ExplodingToolbox;

#[async_trait]
impl SocraToolbox for ExplodingToolbox {
    async fn switch_mode(&self, _target: &str) -> Result<String, BoxError> {
        panic!("scene_guide touched the toolbox: switch_mode")
    }
    async fn record_exam_result(
        &self,
        _q: &str,
        _v: &str,
        _n: &str,
        _c: &str,
        _a: Option<i64>,
    ) -> Result<String, BoxError> {
        panic!("scene_guide touched the toolbox: record_exam_result")
    }
    async fn import_deck(&self, _path: &str) -> Result<String, BoxError> {
        panic!("scene_guide touched the toolbox: import_deck")
    }
    async fn start_deck(&self, _d: &str, _s: &str, _m: &str, _n: i64) -> Result<String, BoxError> {
        panic!("scene_guide touched the toolbox: start_deck")
    }
    async fn next_card(&self, _skip: bool, _attempt: Option<i64>) -> Result<String, BoxError> {
        panic!("scene_guide touched the toolbox: next_card")
    }
    async fn search_transcript(&self, _query: &str, _limit: i64) -> Result<Vec<Value>, BoxError> {
        panic!("scene_guide touched the toolbox: search_transcript")
    }
    async fn present(&self, _scene: &Value) -> Result<String, BoxError> {
        panic!("scene_guide touched the toolbox: present")
    }
    async fn clear_scene(&self) -> Result<String, BoxError> {
        panic!("scene_guide touched the toolbox: clear_scene")
    }
    async fn point_at(&self, _targets: &Value) -> Result<String, BoxError> {
        panic!("scene_guide touched the toolbox: point_at")
    }
    async fn show_result(&self, _args: &Value) -> Result<String, BoxError> {
        panic!("scene_guide touched the toolbox: show_result")
    }
    async fn replay_step(&self, _args: &Value) -> Result<String, BoxError> {
        panic!("scene_guide touched the toolbox: replay_step")
    }
}

#[test]
fn every_spec_matches_python_byte_for_byte_and_modes_get_the_same_specs() {
    let expected: Value = serde_json::from_str(TOOL_SPECS_FIXTURE).expect("JSON");
    let expected_specs = expected["specs"].as_array().expect("a list");
    for language in Language::ALL {
        // No description or schema depends on the language.
        let specs = tool_specs_in(language);
        assert_eq!(specs.len(), 12);
        assert_eq!(specs.len(), expected_specs.len());
        for (spec, python) in specs.iter().zip(expected_specs) {
            assert_eq!(spec.id, text(python, "id"));
            assert_eq!(spec.description, text(python, "description"), "{}", spec.id);
            assert_eq!(
                serde_json::to_string(&spec.schema).expect("JSON"),
                text(python, "schema_json"),
                "{}",
                spec.id
            );
        }
        for mode in mode_catalogue(language) {
            let ids: Vec<&str> = specs_in(&specs, &mode).iter().map(|spec| spec.id).collect();
            let python_ids: Vec<&str> = expected["specs_for"][mode.id.as_str()]
                .as_array()
                .expect("a list")
                .iter()
                .map(|id| id.as_str().expect("a string"))
                .collect();
            assert_eq!(ids, python_ids, "{language:?} {}", mode.id.as_str());
        }
    }
}

#[test]
fn the_switch_mode_tool_offers_agent_mentor_and_exam() {
    let specs = specs();
    let spec = specs
        .iter()
        .find(|s| s.id == "switch_mode")
        .expect("a spec");
    assert_eq!(
        spec.schema["properties"]["mode"]["enum"],
        json!(["agent", "mentor", "exam"])
    );
    assert!(spec.description.contains("coding"));
}

#[tokio::test]
async fn the_scene_guide_tool_returns_the_guide_without_the_toolbox() {
    let specs = specs();
    let spec = specs
        .iter()
        .find(|s| s.id == SCENE_GUIDE_TOOL)
        .expect("a spec");
    assert_eq!(spec.schema["properties"]["topic"]["enum"], json!(TOPICS));
    assert_eq!(spec.schema["required"], json!(["topic"]));

    let args = json!({"topic": "concept"});
    let text = spec
        .call(&ExplodingToolbox, args.as_object().expect("an object"))
        .await;

    assert_eq!(text.expect("no error"), guide("concept"));
}

#[test]
fn both_modes_list_scene_guide() {
    assert_eq!(SCENE_GUIDE_TOOL, "scene_guide");
    let specs = specs();
    for id in ["mentor", "exam"] {
        let mode = mode(id);
        assert!(mode.tools.contains(SCENE_GUIDE_TOOL));
        assert!(
            specs_in(specs, &mode)
                .iter()
                .any(|s| s.id == SCENE_GUIDE_TOOL)
        );
    }
}

#[test]
fn present_no_longer_embeds_the_whole_format_guide() {
    let specs = specs();
    let spec = specs.iter().find(|s| s.id == "present").expect("a spec");
    assert!(!spec.description.contains(SCENE_GUIDE));
    assert!(spec.description.len() < SCENE_GUIDE.len() / 2);
    assert!(spec.description.contains(PRESENT_SUMMARY));
    assert!(spec.description.contains("scene_guide"));
    assert!(spec.description.contains("once more"));
}

#[tokio::test]
async fn the_tool_without_a_text_topic_asks_for_one() {
    let specs = specs();
    let spec = specs
        .iter()
        .find(|s| s.id == SCENE_GUIDE_TOOL)
        .expect("a spec");
    for args in [
        json!({}),
        json!({"topic": null}),
        json!({"topic": ""}),
        json!({"topic": 3}),
    ] {
        let text = spec
            .call(&ExplodingToolbox, args.as_object().expect("an object"))
            .await;
        assert_eq!(text.expect("no error"), MISSING_TOPIC, "{args}");
    }
}

#[test]
fn the_present_description_ends_with_its_summary() {
    // The present spec is built from the summary.
    assert!(spec("present").description.ends_with(PRESENT_SUMMARY));
}
