//! Every handler and `CallbackToolbox` of `socra_tools` against Python.
//!
//! 1. Every handler over a matrix of arguments (`handler_matrix_<lang>.json`,
//!    `generate_handler_matrix.py`): the returned text and the toolbox calls, in order.
//! 2. `CallbackToolbox` over decks x mode x method (`callback_toolbox_cases.json`,
//!    `generate_callback_toolbox_cases.py`): the answer, the callbacks and deck methods called, and
//!    their order.
//!
//! The matrix cases Rust cannot represent are the documented differences (README, "Differences
//! from Python"): `*_is_documented` tests below say exactly which and what Rust does instead.
//! No test reads `SOCRA_LANGUAGE`.

mod common;

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use serde_json::{Value, json};
use server_rs::domain::decks::DEFAULT_NEW_LIMIT;
use server_rs::domain::speech::Language;
use server_rs::ports::{BoxError, SocraToolbox};
use server_rs::socra_tools::{CallbackToolbox, DeckTools, ToolSpec, tool_specs_in};

use common::{Fake, Seen, hit, logging, matrix_reply, run};

fn specs() -> &'static [ToolSpec] {
    static SPECS: OnceLock<Vec<ToolSpec>> = OnceLock::new();
    SPECS.get_or_init(|| tool_specs_in(Language::En))
}

fn spec(name: &str) -> &'static ToolSpec {
    specs().iter().find(|s| s.id == name).expect("a spec")
}

// --- the handlers against Python -----------------------------------------------------------------------

const BAD_RECORD: &str =
    "The attempt must be the whole number next_card gave; nothing was recorded.";
const BAD_SKIP: &str = "The attempt must be the whole number next_card gave; nothing was skipped.";

/// A `{"$bigint": digits}` of the fixture as the number Rust receives or records.
fn bigint(value: &Value, saturate: bool) -> Value {
    let Some(digits) = value.get("$bigint").and_then(Value::as_str) else {
        return value.clone();
    };
    // An int such as `int(1e308)` is beyond even i128: only its sign matters when clamping.
    if saturate {
        return match digits.parse::<i128>() {
            Ok(number) => json!(
                i64::try_from(number.clamp(i128::from(i64::MIN), i128::from(i64::MAX)))
                    .expect("clamped")
            ),
            Err(_) if digits.starts_with('-') => json!(i64::MIN),
            Err(_) => json!(i64::MAX),
        };
    }
    json!(digits.parse::<u64>().expect("a u64"))
}

/// What Rust must answer and record for a matrix case: Python's, except for the documented
/// differences of an int beyond `i64` (README, "Differences from Python").
fn rust_expected(case: &Value) -> (String, Vec<Value>) {
    let handler = case["handler"].as_str().expect("a handler");
    let ok = case["result"]["ok"]
        .as_str()
        .expect("a returned text")
        .to_string();
    let calls: Vec<Value> = case["calls"].as_array().expect("a list").clone();
    if !case["beyond_i64"].as_bool().expect("a bool") {
        return (ok, calls);
    }
    let map_calls = |saturate: bool| -> Vec<Value> {
        calls
            .iter()
            .map(|call| {
                Value::Array(
                    call.as_array()
                        .expect("a call")
                        .iter()
                        .map(|a| bigint(a, saturate))
                        .collect(),
                )
            })
            .collect()
    };
    match handler {
        // The port takes an `i64`: the attempt is refused with the text for a non-number.
        "record_exam_result" => (BAD_RECORD.to_string(), vec![]),
        "next_card" => (BAD_SKIP.to_string(), vec![]),
        // The value is clamped (and the deck session clamps it again).
        "start_deck" | "search_transcript" => (ok, map_calls(true)),
        // The toolbox takes a JSON value, which holds a u64.
        "present" | "point_at" => (ok, map_calls(false)),
        other => panic!("{other} has no int beyond i64 to record"),
    }
}

async fn replay_matrix(language: Language, fixture: &str) {
    let fixture: Value = serde_json::from_str(fixture).expect("the fixture is JSON");
    assert_eq!(fixture["language"], language.code());
    let specs = tool_specs_in(language);
    let cases = fixture["cases"].as_array().expect("a list");
    assert!(cases.len() > 800);
    let (mut replayed, mut unrepresentable, mut differences) = (0, 0, 0);
    let mut handlers = BTreeSet::new();
    for case in cases {
        let id = case["id"].as_u64().expect("an id");
        let handler = case["handler"].as_str().expect("a handler");
        let at = format!(
            "case {id}: {handler}({})",
            case["args_repr"]
                .as_str()
                .expect("text")
                .chars()
                .take(100)
                .collect::<String>()
        );
        if !case["representable"].as_bool().expect("a bool") {
            // A Python value that is not a `serde_json::Value` (README, "Differences from Python").
            assert!(case["args"].is_null(), "{at}");
            unrepresentable += 1;
            continue;
        }
        let (expected_text, expected_calls) = rust_expected(case);
        let toolbox = Fake::new(
            case["hits"].as_array().expect("a list").clone(),
            matrix_reply,
        );
        let spec = specs.iter().find(|s| s.id == handler).expect("a spec");
        let args = case["args"].as_object().expect("an object");

        let text = spec
            .call(&toolbox, args)
            .await
            .unwrap_or_else(|e| panic!("{at}: {e}"));

        assert_eq!(text, expected_text, "{at}");
        assert_eq!(toolbox.calls(), expected_calls, "{at}");
        replayed += 1;
        differences += usize::from(case["beyond_i64"].as_bool().expect("a bool"));
        handlers.insert(handler);
    }
    assert_eq!(replayed + unrepresentable, cases.len());
    assert!(replayed > 800 - 60, "replayed {replayed}");
    assert_eq!(handlers.len(), 12, "every handler is in the matrix");
    // The documented differences: 58 values Rust cannot hold and the beyond-`i64` cases.
    assert_eq!(unrepresentable, 58);
    assert_eq!(differences, 40, "the replayed beyond-`i64` cases");
}

#[tokio::test]
async fn every_handler_does_what_python_does_over_the_matrix_in_english() {
    replay_matrix(
        Language::En,
        include_str!("fixtures/handler_matrix_en.json"),
    )
    .await;
}

#[tokio::test]
async fn every_handler_does_what_python_does_over_the_matrix_in_spanish() {
    replay_matrix(
        Language::Es,
        include_str!("fixtures/handler_matrix_es.json"),
    )
    .await;
}

/// Every matrix case Rust skips, as Python's `repr` of its arguments. Each holds a value a
/// `serde_json::Value` does not keep as Python does (README, "Values a `serde_json::Value` cannot
/// hold"): `inf`, `-inf` or `nan` (`json.loads` accepts them, `serde_json` does not), or an int
/// outside `i64::MIN..=u64::MAX` (`-9223372036854775809`, `2**64` = `18446744073709551616`,
/// `2**70` = `1180591620717411303424` and `-2**70`), which arrives as a rounded float. They are
/// listed whole, so a case that is added or dropped fails the test. `int(inf)` raises
/// `OverflowError`, the only exception any case records.
const UNREPRESENTABLE: [&str; 58] = [
    "{'attempt': -1180591620717411303424}",
    "{'attempt': -9223372036854775809}",
    "{'attempt': -inf}",
    "{'attempt': 1180591620717411303424}",
    "{'attempt': 18446744073709551616}",
    "{'attempt': inf}",
    "{'attempt': nan}",
    "{'deck': 'd', 'mode': 1180591620717411303424}",
    "{'deck': 'd', 'new_limit': -1180591620717411303424}",
    "{'deck': 'd', 'new_limit': -9223372036854775809}",
    "{'deck': 'd', 'new_limit': -inf}",
    "{'deck': 'd', 'new_limit': 1180591620717411303424}",
    "{'deck': 'd', 'new_limit': 18446744073709551616}",
    "{'deck': 'd', 'new_limit': inf}",
    "{'deck': 'd', 'new_limit': nan}",
    "{'deck': 'd', 'subdeck': 1180591620717411303424}",
    "{'deck': 1180591620717411303424}",
    "{'mode': 1180591620717411303424}",
    "{'path': 1180591620717411303424}",
    "{'query': 'auth', 'limit': -1180591620717411303424}",
    "{'query': 'auth', 'limit': -9223372036854775809}",
    "{'query': 'auth', 'limit': -inf}",
    "{'query': 'auth', 'limit': 1180591620717411303424}",
    "{'query': 'auth', 'limit': 18446744073709551616}",
    "{'query': 'auth', 'limit': inf}",
    "{'query': 'auth', 'limit': nan}",
    "{'query': 1180591620717411303424}",
    "{'question': 'Q', 'verdict': 'correct', 'note': 1180591620717411303424}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'attempt': -1180591620717411303424}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'attempt': -9223372036854775809}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'attempt': -inf}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'attempt': 1180591620717411303424}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'attempt': 18446744073709551616}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'attempt': inf}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'attempt': nan}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'card': 'c1', 'attempt': -1180591620717411303424}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'card': 'c1', 'attempt': -9223372036854775809}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'card': 'c1', 'attempt': -inf}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'card': 'c1', 'attempt': 1180591620717411303424}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'card': 'c1', 'attempt': 18446744073709551616}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'card': 'c1', 'attempt': inf}",
    "{'question': 'Q', 'verdict': 'partial', 'note': 'n', 'card': 'c1', 'attempt': nan}",
    "{'question': 1180591620717411303424, 'verdict': 'correct', 'note': 'n'}",
    "{'question': 1180591620717411303424, 'verdict': 'incorrect', 'note': 1180591620717411303424, 'card': 'c1'}",
    "{'skip': True, 'attempt': -1180591620717411303424}",
    "{'skip': True, 'attempt': -9223372036854775809}",
    "{'skip': True, 'attempt': -inf}",
    "{'skip': True, 'attempt': 1180591620717411303424}",
    "{'skip': True, 'attempt': 18446744073709551616}",
    "{'skip': True, 'attempt': inf}",
    "{'skip': True, 'attempt': nan}",
    "{'verdict': 'correct', 'card': ' c9 ', 'attempt': -1180591620717411303424}",
    "{'verdict': 'correct', 'card': ' c9 ', 'attempt': -9223372036854775809}",
    "{'verdict': 'correct', 'card': ' c9 ', 'attempt': -inf}",
    "{'verdict': 'correct', 'card': ' c9 ', 'attempt': 1180591620717411303424}",
    "{'verdict': 'correct', 'card': ' c9 ', 'attempt': 18446744073709551616}",
    "{'verdict': 'correct', 'card': ' c9 ', 'attempt': inf}",
    "{'verdict': 'correct', 'card': ' c9 ', 'attempt': nan}",
];

fn unrepresentable_in(fixture: &str) -> (BTreeSet<String>, usize) {
    let fixture: Value = serde_json::from_str(fixture).expect("JSON");
    let mut skipped = BTreeSet::new();
    let mut total = 0;
    for case in fixture["cases"].as_array().expect("a list") {
        let repr = case["args_repr"].as_str().expect("text");
        if case["representable"] == false {
            total += 1;
            skipped.insert(repr.to_string());
        }
        if let Some(error) = case["result"].get("error") {
            assert_eq!(case["representable"], false, "{repr}");
            assert!(repr.contains("inf"), "{repr}");
            assert_eq!(error["class"], "OverflowError", "{repr}");
            assert_eq!(error["message"], "cannot convert float infinity to integer");
        }
    }
    (skipped, total)
}

#[test]
fn the_unrepresentable_matrix_cases_are_exactly_the_documented_ones() {
    let documented: BTreeSet<String> = UNREPRESENTABLE.iter().map(|s| (*s).to_string()).collect();
    assert_eq!(
        documented.len(),
        UNREPRESENTABLE.len(),
        "a duplicate in the list"
    );
    for (language, fixture) in [
        ("en", include_str!("fixtures/handler_matrix_en.json")),
        ("es", include_str!("fixtures/handler_matrix_es.json")),
    ] {
        let (skipped, total) = unrepresentable_in(fixture);
        assert_eq!(
            total,
            skipped.len(),
            "{language}: two skipped cases share arguments"
        );
        assert_eq!(skipped, documented, "{language}");
    }
}

#[tokio::test]
async fn an_attempt_beyond_i64_is_refused_and_a_limit_beyond_i64_is_clamped() {
    // The documented differences, stated directly.
    let toolbox = Fake::new(vec![hit(1, "user", "s")], matrix_reply);
    let beyond = json!(9_223_372_036_854_775_808_u64);

    let record = run(
        spec("record_exam_result"),
        &toolbox,
        json!({"question": "Q", "verdict": "correct", "card": "c", "attempt": beyond}),
    )
    .await;
    let skip = run(
        spec("next_card"),
        &toolbox,
        json!({"skip": true, "attempt": beyond}),
    )
    .await;
    run(
        spec("start_deck"),
        &toolbox,
        json!({"deck": "d", "new_limit": beyond}),
    )
    .await;
    run(
        spec("search_transcript"),
        &toolbox,
        json!({"query": "q", "limit": beyond}),
    )
    .await;
    run(
        spec("search_transcript"),
        &toolbox,
        json!({"query": "q", "limit": -9_223_372_036_854_775_807_i64 - 1}),
    )
    .await;
    run(
        spec("search_transcript"),
        &toolbox,
        json!({"query": "q", "limit": true}),
    )
    .await;

    assert_eq!((record.as_str(), skip.as_str()), (BAD_RECORD, BAD_SKIP));
    assert_eq!(
        toolbox.calls(),
        [
            json!(["start_deck", "d", "", "review", i64::MAX]),
            json!(["search_transcript", "q", i64::MAX]),
            json!(["search_transcript", "q", 5]),
            json!(["search_transcript", "q", 1]),
        ]
    );
    assert_eq!(DEFAULT_NEW_LIMIT, 20);
}

// --- CallbackToolbox against Python --------------------------------------------------------------------

/// The deck fake of the Python generator: accepting or refusing, logging each call.
struct LoggingDecks {
    accepted: bool,
    log: Seen,
}

#[async_trait]
impl DeckTools for LoggingDecks {
    async fn grade(
        &self,
        card: &str,
        verdict: &str,
        attempt: Option<i64>,
    ) -> Result<(bool, String), BoxError> {
        self.log
            .lock()
            .expect("not poisoned")
            .push(json!(["decks.grade", card, verdict, attempt]));
        Ok((
            self.accepted,
            if self.accepted { "graded" } else { "refused" }.to_string(),
        ))
    }
    async fn import_deck(&self, path: &str) -> Result<String, BoxError> {
        self.log
            .lock()
            .expect("not poisoned")
            .push(json!(["decks.import_deck", path]));
        Ok("imported".into())
    }
    async fn start_deck(
        &self,
        deck: &str,
        subdeck: &str,
        mode: &str,
        limit: i64,
    ) -> Result<String, BoxError> {
        self.log.lock().expect("not poisoned").push(json!([
            "decks.start_deck",
            deck,
            subdeck,
            mode,
            limit
        ]));
        Ok("started".into())
    }
    async fn next_card(&self, skip: bool, attempt: Option<i64>) -> Result<String, BoxError> {
        self.log
            .lock()
            .expect("not poisoned")
            .push(json!(["decks.next_card", skip, attempt]));
        Ok("card".into())
    }
}

fn callback_toolbox(decks: &str, mode: &str, log: &Seen) -> CallbackToolbox {
    let mut toolbox = CallbackToolbox::new(
        logging(
            log,
            |t: String| json!(["switch", t]),
            "switched".to_string(),
        ),
        logging(
            log,
            |(q, v, n): (String, String, String)| json!(["record", q, v, n]),
            "rec".to_string(),
        ),
        logging(
            log,
            |(query, limit): (String, i64)| json!(["search", query, limit]),
            vec![json!({"turn": 1, "role": "user", "snippet": "s"})],
        ),
        logging(
            log,
            |scene: Value| json!(["play", scene]),
            "played".to_string(),
        ),
        logging(log, |(): ()| json!(["clear"]), "cleared".to_string()),
        logging(log, |t: Value| json!(["point", t]), "pointed".to_string()),
        logging(log, |a: Value| json!(["show", a]), "shown".to_string()),
        logging(log, |a: Value| json!(["replay", a]), "replayed".to_string()),
    );
    if decks != "none" {
        toolbox = toolbox.with_decks(Arc::new(LoggingDecks {
            accepted: decks == "accept",
            log: log.clone(),
        }));
    }
    match mode {
        "unset" => toolbox,
        "returns_none" => toolbox.with_mode(|| None),
        other => {
            let other = other.to_string();
            toolbox.with_mode(move || Some(other.clone()))
        }
    }
}

async fn call_method(toolbox: &CallbackToolbox, method: &str, args: &[Value]) -> Value {
    let text = |i: usize| args[i].as_str().expect("text").to_string();
    let result = match method {
        "switch_mode" => toolbox.switch_mode(&text(0)).await.map(Value::from),
        "record_exam_result" => {
            let card = args.get(3).and_then(Value::as_str).unwrap_or("");
            let attempt = args.get(4).and_then(Value::as_i64);
            toolbox
                .record_exam_result(&text(0), &text(1), &text(2), card, attempt)
                .await
                .map(Value::from)
        }
        "import_deck" => toolbox.import_deck(&text(0)).await.map(Value::from),
        "start_deck" => {
            let subdeck = args.get(1).and_then(Value::as_str).unwrap_or("");
            let mode = args.get(2).and_then(Value::as_str).unwrap_or("review");
            let limit = args
                .get(3)
                .and_then(Value::as_i64)
                .unwrap_or(DEFAULT_NEW_LIMIT);
            toolbox
                .start_deck(&text(0), subdeck, mode, limit)
                .await
                .map(Value::from)
        }
        "next_card" => {
            let skip = args.first().and_then(Value::as_bool).unwrap_or(false);
            let attempt = args.get(1).and_then(Value::as_i64);
            toolbox.next_card(skip, attempt).await.map(Value::from)
        }
        "search_transcript" => toolbox
            .search_transcript(&text(0), args[1].as_i64().expect("a limit"))
            .await
            .map(|hits| json!({"hits": hits})),
        "present" => toolbox.present(&args[0]).await.map(Value::from),
        "clear_scene" => toolbox.clear_scene().await.map(Value::from),
        "point_at" => toolbox.point_at(&args[0]).await.map(Value::from),
        "show_result" => toolbox.show_result(&args[0]).await.map(Value::from),
        "replay_step" => toolbox.replay_step(&args[0]).await.map(Value::from),
        other => panic!("unknown method {other}"),
    };
    result.expect("the callbacks succeed")
}

#[tokio::test]
async fn callback_toolbox_answers_and_orders_its_calls_like_python() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/callback_toolbox_cases.json"))
            .expect("the fixture is JSON");
    assert_eq!(cases.len(), 270);
    for case in &cases {
        let (decks, mode, method) = (
            case["decks"].as_str().expect("text"),
            case["mode"].as_str().expect("text"),
            case["method"].as_str().expect("text"),
        );
        let at = format!("decks={decks} mode={mode:?} {method}({})", case["args"]);
        let log: Seen = Arc::default();
        let toolbox = callback_toolbox(decks, mode, &log);

        let result = call_method(&toolbox, method, case["args"].as_array().expect("a list")).await;

        assert_eq!(result, case["result"], "{at}");
        assert_eq!(
            Value::Array(log.lock().expect("not poisoned").clone()),
            case["log"],
            "{at}"
        );
    }
}

#[tokio::test]
async fn the_deck_check_order_differs_by_method_as_in_python() {
    // Without decks `record_exam_result` still records the verdict and then says so; `start_deck`
    // answers "not available" before looking at the mode; `import_deck` and `next_card` look at the
    // mode only when there are decks. A mode callback that returns None is outside Exam mode.
    let log: Seen = Arc::default();
    let outside = callback_toolbox("none", "mentor", &log);
    assert_eq!(
        outside.start_deck("d", "", "review", 20).await.expect("ok"),
        "Decks are not available in this session."
    );
    assert_eq!(
        outside.import_deck("p").await.expect("ok"),
        "Decks are not available in this session."
    );

    let with_decks = callback_toolbox("accept", "returns_none", &log);
    assert!(
        with_decks
            .import_deck("p")
            .await
            .expect("ok")
            .starts_with("The deck exam belongs to Exam mode")
    );
    assert!(
        with_decks
            .next_card(false, None)
            .await
            .expect("ok")
            .starts_with("The deck exam belongs to Exam mode")
    );
    assert!(
        with_decks
            .start_deck("d", "", "review", 20)
            .await
            .expect("ok")
            .starts_with("The deck exam belongs to Exam mode")
    );
    assert!(
        with_decks
            .record_exam_result("Q", "correct", "", "c", None)
            .await
            .expect("ok")
            .starts_with("The deck exam belongs to Exam mode")
    );
    // The verdict is recorded without a card whatever the mode.
    assert_eq!(
        with_decks
            .record_exam_result("Q", "correct", "", "", None)
            .await
            .expect("ok"),
        "rec"
    );
}
