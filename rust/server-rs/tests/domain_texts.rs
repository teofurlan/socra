//! The domain items `socra_tools` needs: the language, the mode catalogue, the scene guide and
//! the constants. Two parts:
//!
//! 1. Every text, per language, against what the Python original computes. The fixtures
//!    `domain_texts_en.json` and `domain_texts_es.json` come from running Python with
//!    `SOCRA_LANGUAGE=en` and `=es` (`tests/fixtures/generate_domain_texts.py`). The tests never read `SOCRA_LANGUAGE`: each takes
//!    the language it checks (ADR-007).
//! 2. Translations of `server/tests/test_modes.py` and `server/tests/test_scene_guide.py` (same
//!    names, without `test_`), run in English, the language the Python suite pins. Skipped:
//!    `test_every_example_is_a_valid_scene` (needs `parse_scene`, which stays in Python until
//!    the scene wave) and `test_the_mcp_server_exposes_scene_guide` (the MCP entrypoint).

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};
use server_rs::domain::decks::{DEFAULT_NEW_LIMIT, MAX_NEW_LIMIT};
use server_rs::domain::modes::{
    self, CLEAR_SCENE, DEFAULT_MODE, IMPORT_DECK, Mode, ModeId, NEXT_CARD, POINT_AT, PRESENT,
    RECORD_EXAM_RESULT, REPLAY_STEP, SCENE_GUIDE_TOOL, SEARCH_TRANSCRIPT, SHOW_RESULT, START_DECK,
    SWITCH_MODE, UnknownMode, get_mode_in, mode_catalogue, plain_agent_instructions, voice_rules,
};
use server_rs::domain::scene::{PRESENT_PURPOSE, PRESENT_SUMMARY, SCENE_GUIDE};
use server_rs::domain::scene_guide::{self, TOPICS, scene_guide_in};
use server_rs::domain::speech::{Language, resolve_language};

const FIXTURE_EN: &str = include_str!("fixtures/domain_texts_en.json");
const FIXTURE_ES: &str = include_str!("fixtures/domain_texts_es.json");

fn fixture(language: Language) -> Value {
    let text = match language {
        Language::En => FIXTURE_EN,
        Language::Es => FIXTURE_ES,
    };
    serde_json::from_str(text).expect("the fixture is JSON")
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key]
        .as_str()
        .unwrap_or_else(|| panic!("{key} is a string"))
}

fn en() -> Vec<Mode> {
    mode_catalogue(Language::En)
}

fn mode(id: &str) -> Mode {
    get_mode_in(Language::En, id).expect("a known mode")
}

fn instructions(id: &str) -> String {
    mode(id).instructions
}

// --- the texts, per language, against Python -------------------------------------------------------

#[test]
fn the_fixtures_are_for_the_languages_they_are_named_after() {
    assert_eq!(text(&fixture(Language::En), "language"), "en");
    assert_eq!(text(&fixture(Language::Es), "language"), "es");
}

#[test]
fn resolve_language_matches_python_for_unset_blank_unknown_and_padded_values() {
    // The same list is in both fixtures: `resolve_language` is a pure function of its argument.
    for language in Language::ALL {
        let cases = fixture(language)["resolve_language"].clone();
        let cases = cases.as_array().expect("a list");
        assert!(cases.len() >= 20);
        for case in cases {
            let input = case["input"].as_str();
            assert_eq!(
                resolve_language(input).code(),
                text(case, "code"),
                "resolve_language({input:?})"
            );
        }
    }
}

#[test]
fn an_unset_or_unknown_language_resolves_to_english() {
    assert_eq!(resolve_language(None), Language::En);
    assert_eq!(resolve_language(Some("")), Language::En);
    assert_eq!(resolve_language(Some("xx")), Language::En);
    assert_eq!(resolve_language(Some(" ES ")), Language::Es);
    assert_eq!(resolve_language(Some("EN")), Language::En);
}

#[test]
fn the_language_name_is_what_python_calls_it() {
    for language in Language::ALL {
        assert_eq!(language.name(), text(&fixture(language), "language_name"));
        assert_eq!(language.code(), text(&fixture(language), "language"));
    }
}

#[test]
fn the_voice_rules_and_the_plain_agent_instructions_match_python_in_both_languages() {
    for language in Language::ALL {
        let expected = fixture(language);
        assert_eq!(
            voice_rules(language),
            text(&expected, "voice_rules"),
            "{language:?}"
        );
        assert_eq!(
            plain_agent_instructions(language),
            text(&expected, "plain_agent_instructions"),
            "{language:?}"
        );
    }
}

#[test]
fn the_tool_id_constants_match_python() {
    let expected = fixture(Language::En)["tool_ids"].clone();
    let ours = [
        ("SWITCH_MODE", SWITCH_MODE),
        ("SEARCH_TRANSCRIPT", SEARCH_TRANSCRIPT),
        ("RECORD_EXAM_RESULT", RECORD_EXAM_RESULT),
        ("PRESENT", PRESENT),
        ("CLEAR_SCENE", CLEAR_SCENE),
        ("POINT_AT", POINT_AT),
        ("SHOW_RESULT", SHOW_RESULT),
        ("REPLAY_STEP", REPLAY_STEP),
        ("SCENE_GUIDE_TOOL", SCENE_GUIDE_TOOL),
        ("IMPORT_DECK", IMPORT_DECK),
        ("START_DECK", START_DECK),
        ("NEXT_CARD", NEXT_CARD),
    ];
    assert_eq!(expected.as_object().map(Map::len), Some(ours.len()));
    for (name, value) in ours {
        assert_eq!(expected[name], value, "{name}");
    }
}

#[test]
fn every_field_of_every_mode_matches_python_in_both_languages() {
    for language in Language::ALL {
        let expected = fixture(language);
        let expected = expected["modes"].as_array().expect("a list");
        let ours = mode_catalogue(language);
        assert_eq!(ours.len(), expected.len());
        for (mode, python) in ours.iter().zip(expected) {
            let at = format!("{language:?} {}", mode.id.as_str());
            assert_eq!(mode.id.as_str(), text(python, "key"), "{at}");
            assert_eq!(mode.id.as_str(), text(python, "id"), "{at}");
            assert_eq!(mode.label, text(python, "label"), "{at}");
            assert_eq!(mode.instructions, text(python, "instructions"), "{at}");
            assert_eq!(mode.opening, text(python, "opening"), "{at}");
            assert_eq!(mode.after_pending, text(python, "after_pending"), "{at}");
            let tools: Vec<&str> = mode.tools.iter().map(String::as_str).collect();
            let python_tools: Vec<&str> = python["tools"]
                .as_array()
                .expect("a list")
                .iter()
                .map(|tool| tool.as_str().expect("a string"))
                .collect();
            assert_eq!(tools, python_tools, "{at}");
        }
    }
}

#[test]
fn the_spanish_instructions_tell_the_agent_to_reply_in_spanish() {
    for mode in mode_catalogue(Language::Es) {
        assert!(mode.instructions.contains("Always reply in Spanish"));
        assert!(!mode.instructions.contains("Always reply in English"));
    }
}

#[test]
fn the_default_mode_matches_python() {
    assert_eq!(
        DEFAULT_MODE.as_str(),
        text(&fixture(Language::En), "default_mode")
    );
}

#[test]
fn get_mode_errors_read_like_python_str_of_the_exception() {
    let cases = fixture(Language::En)["get_mode"].clone();
    let cases = cases.as_array().expect("a list");
    assert!(cases.len() >= 10);
    for case in cases {
        let input = text(case, "input");
        let found = get_mode_in(Language::En, input);
        if case["ok"].as_bool() == Some(true) {
            assert!(found.is_ok(), "{input:?}");
        } else {
            assert_eq!(
                found.unwrap_err().to_string(),
                text(case, "message"),
                "{input:?}"
            );
        }
    }
}

#[test]
fn the_scene_and_deck_constants_match_python() {
    let expected = fixture(Language::En);
    assert_eq!(PRESENT_PURPOSE, text(&expected["scene"], "PRESENT_PURPOSE"));
    assert_eq!(PRESENT_SUMMARY, text(&expected["scene"], "PRESENT_SUMMARY"));
    assert_eq!(SCENE_GUIDE, text(&expected["scene"], "SCENE_GUIDE"));
    assert_eq!(expected["decks"]["DEFAULT_NEW_LIMIT"], DEFAULT_NEW_LIMIT);
    assert_eq!(expected["decks"]["MAX_NEW_LIMIT"], MAX_NEW_LIMIT);
}

#[test]
fn the_scene_guide_pieces_and_outputs_match_python_in_both_languages() {
    for language in Language::ALL {
        let expected = fixture(language);
        let guide = &expected["scene_guide"];
        let topics: Vec<&str> = guide["topics"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|topic| topic.as_str().expect("a string"))
            .collect();
        assert_eq!(topics, TOPICS);
        assert_eq!(
            scene_guide::authoring(language),
            text(guide, "authoring"),
            "{language:?}"
        );
        for topic in TOPICS {
            assert_eq!(
                scene_guide::advice(topic),
                guide["advice"][topic].as_str(),
                "{topic}"
            );
            let example = scene_guide::example(topic).expect("an example");
            assert_eq!(
                serde_json::to_string(&example).expect("JSON"),
                text(&guide["examples"], topic),
                "{topic}"
            );
        }
        let outputs = guide["outputs"].as_array().expect("a list");
        assert!(outputs.len() >= 10);
        for case in outputs {
            let topic = text(case, "topic");
            assert_eq!(
                scene_guide_in(language, topic),
                text(case, "text"),
                "{language:?} scene_guide({topic:?})"
            );
        }
    }
}

// --- test_modes.py ----------------------------------------------------------------------------------

#[test]
fn three_modes_with_mentor_as_the_default() {
    let ids: Vec<&str> = en().iter().map(|mode| mode.id.as_str()).collect();
    assert_eq!(ids, ["agent", "mentor", "exam"]);
    assert_eq!(DEFAULT_MODE, ModeId::Mentor);
    assert_eq!(DEFAULT_MODE.as_str(), "mentor");
    assert!(matches!(
        get_mode_in(Language::En, "poet"),
        Err(UnknownMode(_))
    ));
}

#[test]
fn agent_is_a_coding_agent_that_speaks_briefly_and_keeps_the_voice_rules() {
    let mode = mode("agent");
    let text = mode.instructions.to_lowercase();
    assert_eq!(mode.label, "Agent");
    assert!(text.contains("coding agent") && !text.contains("do not edit"));
    assert!(text.contains("never read code"));
    assert!(text.contains("always reply in english") && mode.instructions.contains("switch_mode"));
    let tools: BTreeSet<String> = ["switch_mode", "search_transcript"]
        .map(String::from)
        .into();
    assert_eq!(mode.tools, tools);
}

#[test]
fn every_mode_shares_the_voice_rules_with_plain_agent_sessions() {
    let rules = voice_rules(Language::En);
    assert!(plain_agent_instructions(Language::En).starts_with(&rules));
    for mode in en() {
        assert!(mode.instructions.contains(&rules));
    }
}

#[test]
fn agent_waits_for_the_go_ahead_after_a_handoff() {
    let opening = mode("agent").opening.to_lowercase();
    assert!(opening.contains("one spoken sentence") && opening.contains("go-ahead"));
}

#[test]
fn every_mode_can_switch_and_search_the_previous_session() {
    for mode in en() {
        assert!(mode.tools.contains("switch_mode") && mode.tools.contains("search_transcript"));
    }
}

#[test]
fn every_mode_replies_in_the_language_socra_listens_and_speaks() {
    assert_eq!(Language::En.code(), "en");
    for language in Language::ALL {
        for mode in mode_catalogue(language) {
            assert!(
                mode.instructions
                    .contains(&format!("Always reply in {}", language.name()))
            );
        }
    }
}

#[test]
fn mode_instructions_tell_the_agent_to_reply_in_english() {
    for mode in en() {
        assert!(mode.instructions.contains("Always reply in English"));
        assert!(!mode.instructions.contains("Spanish"));
    }
}

#[test]
fn mentor_and_exam_record_results_and_clear_the_scene() {
    for id in ["mentor", "exam"] {
        let tools = mode(id).tools;
        assert!(tools.contains("record_exam_result") && tools.contains("clear_scene"));
    }
}

#[test]
fn instructions_describe_the_check_after_a_scene() {
    for id in ["mentor", "exam"] {
        let text = instructions(id).to_lowercase();
        assert!(text.contains("check") && text.contains("never"));
        assert!(text.contains("record_exam_result"));
        assert!(text.contains("clear_scene"));
    }
}

#[test]
fn mentor_placeholder_is_a_read_only_explainer() {
    let instructions = instructions("mentor").to_lowercase();
    assert!(instructions.contains("explain"));
    assert!(instructions.contains("do not edit"));
}

#[test]
fn unknown_mode_is_rejected() {
    assert!(get_mode_in(Language::En, "poet").is_err());
    assert_eq!(
        get_mode_in(Language::En, "poet").unwrap_err().to_string(),
        "Unknown mode: 'poet'"
    );
}

#[test]
fn both_modes_offer_scene_guide_alongside_present() {
    for id in ["mentor", "exam"] {
        let tools = mode(id).tools;
        assert!(tools.contains("scene_guide"));
        assert!(tools.contains("present"));
    }
}

#[test]
fn mentor_and_exam_can_point_at_the_scene() {
    for id in ["mentor", "exam"] {
        assert!(mode(id).tools.contains("point_at"));
    }
}

#[test]
fn instructions_tell_the_agent_to_point_before_each_check_question() {
    for id in ["mentor", "exam"] {
        let text = instructions(id);
        assert!(text.contains("point_at") && text.contains("empty list"));
    }
}

#[test]
fn mentor_and_exam_can_show_results_and_replay_steps() {
    for id in ["mentor", "exam"] {
        let tools = mode(id).tools;
        assert!(tools.contains("show_result") && tools.contains("replay_step"));
    }
}

#[test]
fn instructions_describe_the_prediction_question_and_the_replay() {
    for id in ["mentor", "exam"] {
        let text = instructions(id);
        assert!(
            text.contains("show_result")
                && text.contains("prediction")
                && text.contains("replay_step")
        );
        assert!(text.contains("incorrect or partial"));
    }
}

#[test]
fn instructions_ask_for_a_new_explanation_aimed_at_the_mistake_on_replay() {
    for id in ["mentor", "exam"] {
        let text = instructions(id);
        assert!(
            text.contains("new short explanation")
                && text.contains("never the step's original words")
        );
        assert!(text.contains("targets"));
    }
}

// --- test_scene_guide.py ----------------------------------------------------------------------------

fn guide(topic: &str) -> String {
    scene_guide_in(Language::En, topic)
}

/// `_example_of`: the example scene at the end of a guide.
fn example_of(text: &str) -> Value {
    let (_, tail) = text.split_once("Example scene:").expect("an example");
    serde_json::from_str(tail.trim()).expect("JSON")
}

#[test]
fn the_topics_are_code_and_concept() {
    assert_eq!(TOPICS, ["code", "concept"]);
}

#[test]
fn every_topic_returns_the_authoring_rules() {
    for topic in TOPICS {
        let text = guide(topic);
        assert!(text.contains("4 to 10 steps"));
        assert!(text.contains("one idea per step"));
        assert!(text.contains(Language::En.name()));
        assert!(text.contains("call present once more"));
        assert!(text.contains("explain by voice"));
    }
}

#[test]
fn every_topic_returns_the_format_reference() {
    for topic in TOPICS {
        assert!(guide(topic).contains(SCENE_GUIDE));
    }
}

#[test]
fn code_topic_advice_is_about_reading_code_and_flows() {
    let text = guide("code");
    assert!(text.contains("30 lines"));
    assert!(text.contains("focus"));
    assert!(text.contains("diagram"));
}

#[test]
fn concept_topic_advice_is_about_structures() {
    let text = guide("concept");
    assert!(text.contains("hash tables"));
    assert!(text.contains("structure"));
    assert!(text.contains("headline"));
}

#[test]
fn every_example_has_4_to_10_steps() {
    for topic in TOPICS {
        let example = scene_guide::example(topic).expect("an example");
        let steps = example["steps"].as_array().expect("a list").len();
        assert!((4..=10).contains(&steps), "{topic}");
        assert_eq!(example, example_of(&guide(topic)), "{topic}");
    }
}

#[test]
fn the_code_example_pairs_a_diagram_with_focused_code() {
    let example = scene_guide::example("code").expect("an example");
    let objects = example["objects"].as_array().expect("a list");
    let primitives: BTreeSet<&str> = objects
        .iter()
        .filter_map(|o| o["primitive"].as_str())
        .collect();
    assert!(primitives.contains("diagram") && primitives.contains("code"));
    let actions: Vec<&str> = example["cues"]
        .as_array()
        .expect("a list")
        .iter()
        .flat_map(|cue| cue["do"].as_array().expect("a list").iter())
        .filter_map(|action| action["action"].as_str())
        .collect();
    assert!(actions.contains(&"focus"));
}

#[test]
fn the_concept_example_uses_a_hash_table_structure() {
    let example = scene_guide::example("concept").expect("an example");
    let objects = example["objects"].as_array().expect("a list");
    let kinds: Vec<&Value> = objects
        .iter()
        .filter(|o| o["primitive"] == "structure")
        .map(|o| &o["params"]["kind"])
        .collect();
    assert_eq!(kinds, [&json!("hashTable")]);
    let headlines = objects
        .iter()
        .filter(|o| o["primitive"] == "headline")
        .count();
    assert!(headlines <= 1);
}

#[test]
fn an_unknown_topic_names_the_valid_ones() {
    let text = guide("poem");
    assert!(text.contains("code") && text.contains("concept"));
    assert!(!text.contains("{\"version\""));
}

#[test]
fn mentor_is_told_to_show_structure_flow_or_data() {
    let text = instructions("mentor");
    assert!(text.contains("scene_guide") && text.contains("present"));
    assert!(text.contains("structure") && text.contains("flow") && text.contains("data"));
}

#[test]
fn exam_may_show_the_code_a_question_refers_to_but_never_the_answer() {
    let text = instructions("exam");
    assert!(text.contains("scene_guide"));
    assert!(text.to_lowercase().contains("never show the answer"));
}

const MISSING_TOPIC: &str = "A topic is required. Valid topics: code, concept.";

#[test]
fn an_empty_topic_asks_for_one() {
    assert_eq!(guide(""), MISSING_TOPIC);
}

#[test]
fn present_says_the_user_may_control_the_scene_while_it_plays() {
    assert!(PRESENT_SUMMARY.contains("pause, repeat, go back, skip or stop"));
}

#[test]
fn mentor_reads_files_with_file_tools_not_shell_commands() {
    let instructions = instructions("mentor");
    assert!(instructions.contains("file reading and search tools"));
    assert!(instructions.contains("not shell commands"));
}

#[test]
fn the_process_language_wrappers_agree_with_the_explicit_ones() {
    // Whatever SOCRA_LANGUAGE the machine has, the wrapper is the explicit function for it.
    let language = server_rs::domain::speech::language();
    assert_eq!(modes::modes().len(), 3);
    assert_eq!(
        modes::get_mode("exam").expect("a mode").instructions,
        get_mode_in(language, "exam").expect("a mode").instructions
    );
    assert_eq!(
        scene_guide::scene_guide("code"),
        scene_guide_in(language, "code")
    );
    assert_eq!(
        server_rs::domain::speech::speech_language_name(),
        language.name()
    );
    assert_eq!(
        server_rs::domain::speech::speech_language(),
        language.code()
    );
}
