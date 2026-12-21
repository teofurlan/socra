//! `pyfmt` against Python: the coercions the tool handlers of `socra_tools.py` apply to their
//! arguments (`str(x)`, `repr`, truthiness, `int(x)`, `float` repr, `str.isspace`, `isprintable`).
//!
//! - `pyunicode.json` over every code point (`tests/fixtures/generate_pyunicode.py`).
//! - `pyfmt_cases.json` over values (`tests/fixtures/generate_pyfmt_cases.py`).
//!
//! Both fixtures are Python output, committed apart from this file and never edited by hand; each
//! generator's header gives the command that regenerates its fixture byte for byte.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use server_rs::pyfmt::{
    PyInt, py_decimal, py_float_repr, py_int, py_is_int, py_is_printable, py_isspace, py_repr,
    py_str, py_strip, py_truthy,
};

fn pyunicode() -> Value {
    serde_json::from_str(include_str!("fixtures/pyunicode.json")).expect("the fixture is JSON")
}

fn code_points(list: &Value) -> BTreeSet<u32> {
    list.as_array()
        .expect("a list")
        .iter()
        .map(|cp| u32::try_from(cp.as_u64().expect("a number")).expect("a code point"))
        .collect()
}

#[test]
fn py_isspace_matches_pythons_str_isspace_over_every_code_point() {
    let expected = code_points(&pyunicode()["whitespace"]);
    for cp in 0..=0x10ffff_u32 {
        if let Some(c) = char::from_u32(cp) {
            assert_eq!(py_isspace(c), expected.contains(&cp), "U+{cp:04X}");
        }
    }
    assert_eq!(py_strip("\u{1c} a b \u{3000}\n"), "a b");
}

#[test]
fn py_is_printable_matches_pythons_str_isprintable_over_every_code_point() {
    let fixture = pyunicode();
    let ranges: Vec<(u32, u32)> = fixture["nonprintable_ranges"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|pair| {
            let bound = |i: usize| {
                u32::try_from(pair[i].as_u64().expect("a number")).expect("a code point")
            };
            (bound(0), bound(1))
        })
        .collect();
    assert!(ranges.len() > 100);
    // The interpreter that made the fixture and the crate's tables must share a Unicode version.
    assert_eq!(fixture["unidata_version"], "16.0.0");
    let mut nonprintable = vec![false; 0x110000];
    for (low, high) in &ranges {
        for cp in *low..=*high {
            nonprintable[usize::try_from(cp).expect("a small number")] = true;
        }
    }
    for cp in 0..=0x10ffff_u32 {
        if let Some(c) = char::from_u32(cp) {
            let nonprintable = nonprintable[usize::try_from(cp).expect("a small number")];
            assert_eq!(py_is_printable(c), !nonprintable, "U+{cp:04X}");
        }
    }
}

#[test]
fn py_decimal_matches_pythons_unicodedata_decimal_over_every_code_point() {
    let fixture = pyunicode();
    let expected: BTreeMap<u32, u32> = fixture["decimal"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|pair| {
            (
                u32::try_from(pair[0].as_u64().expect("a number")).expect("a code point"),
                u32::try_from(pair[1].as_u64().expect("a number")).expect("a digit"),
            )
        })
        .collect();
    assert!(expected.len() > 600);
    for cp in 0..=0x10ffff_u32 {
        if let Some(c) = char::from_u32(cp) {
            assert_eq!(py_decimal(c), expected.get(&cp).copied(), "U+{cp:04X}");
        }
    }
}

fn pyfmt_cases() -> Vec<Value> {
    serde_json::from_str(include_str!("fixtures/pyfmt_cases.json")).expect("the fixture is JSON")
}

fn describe(value: &Value) -> String {
    let text = value.to_string();
    text.chars().take(80).collect()
}

#[test]
fn str_repr_and_truthiness_match_python_for_every_value() {
    let cases = pyfmt_cases();
    assert!(cases.len() > 150);
    for case in &cases {
        let value = &case["value"];
        assert_eq!(
            py_str(value),
            case["str"].as_str().expect("text"),
            "str({})",
            describe(value)
        );
        assert_eq!(
            py_repr(value),
            case["repr"].as_str().expect("text"),
            "repr({})",
            describe(value)
        );
        assert_eq!(
            py_truthy(value),
            case["truthy"].as_bool().expect("a bool"),
            "bool({})",
            describe(value)
        );
        if let Some(stripped) = case["strip"].as_str() {
            assert_eq!(
                py_strip(value.as_str().expect("text")),
                stripped,
                "strip({})",
                describe(value)
            );
        }
    }
}

#[test]
fn int_matches_python_for_every_value_including_the_exception() {
    for case in pyfmt_cases() {
        let value = &case["value"];
        let got = py_int(value);
        let at = format!("int({})", describe(value));
        match (&case["int"]["ok"], &case["int"]["error"]) {
            (Value::String(digits), _) => match got.unwrap_or_else(|e| panic!("{at}: {e}")) {
                PyInt::Fits(n) => assert_eq!(&n.to_string(), digits, "{at}"),
                PyInt::Huge { negative } => {
                    assert!(digits.parse::<i64>().is_err(), "{at}: {digits} fits an i64");
                    assert_eq!(digits.starts_with('-'), negative, "{at}");
                }
            },
            (_, Value::Object(error)) => {
                let error_got = got.expect_err(&at);
                assert_eq!(
                    error_got.class,
                    error["class"].as_str().expect("text"),
                    "{at}"
                );
                assert_eq!(
                    error_got.message,
                    error["message"].as_str().expect("text"),
                    "{at}"
                );
            }
            other => panic!("{at}: a case has neither a result nor an error: {other:?}"),
        }
    }
}

#[test]
fn float_repr_follows_python_around_the_scientific_thresholds() {
    for (x, text) in [
        (0.0001, "0.0001"),
        (0.00001, "1e-05"),
        (1e15, "1000000000000000.0"),
        (1e16, "1e+16"),
        (1.5e300, "1.5e+300"),
        (-0.0, "-0.0"),
        (123_456_789.123_456_79, "123456789.12345679"),
        (f64::INFINITY, "inf"),
        (f64::NEG_INFINITY, "-inf"),
    ] {
        assert_eq!(py_float_repr(x), text);
    }
}

/// What `json.loads` and a `serde_json` without `arbitrary_precision` do differently with a JSON
/// number the `Value` cannot hold exactly. Python: the exact int, or `inf`, or the int `0`. The
/// differences are documented in the README; this test keeps them from changing unnoticed.
#[test]
fn json_numbers_beyond_the_value_arrive_as_floats_unlike_python() {
    for (text, shown, is_int) in [
        ("100000000000000000000", "1e+20", false),
        ("18446744073709551615", "18446744073709551615", true),
        ("18446744073709551616", "1.8446744073709552e+19", false),
        ("-9223372036854775808", "-9223372036854775808", true),
        ("-9223372036854775809", "-9.223372036854776e+18", false),
        ("-0", "-0.0", false),
        ("0", "0", true),
    ] {
        let value: Value = serde_json::from_str(text).expect("a JSON number");
        assert_eq!(py_str(&value), shown, "{text}");
        assert_eq!(py_is_int(&value), is_int, "{text}");
    }
    assert!(serde_json::from_str::<Value>("1e400").is_err());
}
