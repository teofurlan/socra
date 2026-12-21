"""Regenerates pyfmt_cases.json: what Python does with agent-supplied JSON values, for `pyfmt`.

Run from the `server` directory with the server's interpreter (`;` separates paths on Windows,
`:` elsewhere):

    cd server && PYTHONPATH="src;." uv run --no-sync python ../rust/server-rs/tests/fixtures/generate_pyfmt_cases.py

Each case holds a JSON value and, produced by Python, `str(value)`, `repr(value)`, whether it is
truthy, `str(value).strip()` for text, and `int(value)` (the decimal text, or the exception class
and message). Values a `serde_json::Value` cannot hold (an int beyond the u64 range, NaN,
Infinity) are not cases; the handler matrix lists them as unrepresentable instead.
"""
import json
import pathlib
import random
import struct

SMALL = [
    None, True, False, 0, 1, -1, 7, 42, -42, 10**9,
    2**31, 2**53, 2**53 + 1, 2**63 - 1, 2**63, 2**64 - 1, -(2**63),
    0.0, -0.0, 1.0, -1.0, 0.5, 1.5, 2.5, -2.5, 3.9, -3.9, 0.1, 0.30000000000000004, 100.0, 123.456,
    1e-5, 1e-4, 0.0001, 0.00012345, 1e-7, 1.5e-10, 5e-324, 2.2250738585072014e-308,
    1e15, 123456789012345.0, 1234567890123456.0, 9999999999999998.0, 1e16, 1.5e16, 12345678901234567.0,
    1e22, 1e100, 1.7976931348623157e308, 9007199254740993.0,
    9.223372036854776e18, -9.223372036854776e18, 1e19, 1e20, -1e20, 1.8446744073709552e19, 1e300,
    "", " ", "a", "abc", "Hello, World", "it's", 'say "hi"', "both ' and \"", "back\\slash", "tab\there",
    "line\nbreak", "cr\rhere", "\x00", "\x07", "\x1b[0m", "\x1c", "\x7f", "\x85", "\xa0", "\u1680", "\u2003",
    "\u200b", "\u2028", "\u2029", "\u202f", "\u3000", "\ufeff", "\ufffe", "\ue000", "\ud7ff", "\u0378",
    "é", "ñ", "日本語", "😀", "\U000e0001", "\U0010ffff", "\U0001d173", "\U000110bd", "ß", "İ", "ǅ", "ﬁ",
    "123", "-123", "+123", "  42  ", "\t\n 42 \r\x0b\x0c", "\x1c42", "42\x1f", "\x8542\xa0", "\u30001\u2003",
    "1_000", "1__0", "_1", "1_", "+_1", "-_1", "1_2_3", "0_0", "00", "007", "-0", "+0", "- 5", "+ 5", "--5", "+-5",
    "5-", "1 2", "1,000", "1.5", "1e3", "0x10", "0b1", "0o7", "٣", "١٢٣", "१२३", "１２", "𝟏𝟐", "²", "⅓", "Ⅷ",
    "abc123", "12abc", "nan", "inf", "-inf", "None", "True", "x" * 300, "9" * 20, "9" * 30, "-" + "9" * 30,
    "9223372036854775807", "9223372036854775808", "-9223372036854775808", "-9223372036854775809",
    "18446744073709551615", "18446744073709551616", "0" * 4300, "0" * 4301, "1" * 4300, "1" * 4301,
    "1_" + "0" * 4300, "1" * 5000 + "x", "1" * 5000 + "__", "x" + "1" * 5000, "0" * 5000,
    [], [1], [1, 2, 3], ["a"], ["it's", 'say "hi"'], [None, True, False, 1.5], [[]], [[1, [2, "x"]], {"k": [3]}],
    ["a\nb", "\u0378", "é"], [0], [""], [[], {}],
    {}, {"a": 1}, {"a": 1, "b": [1, 2], "c": {"d": None}}, {"it's": "x", 'q"': 'y'}, {"": ""}, {"k": 0.1},
    {"é": "日本"}, {"a": {"b": {"c": [True]}}},
]


# Floats whose JSON text needs 16 or 17 significant digits: a parser without exact rounding reads
# some of them one ulp off (`float_roundtrip` in serde_json).
LONG_FLOATS = [
    123456789.12345679, -250778.36365138914, 1e-307, 5.5642831874836883e17, 0.1 + 0.2, 1 / 3,
    2 / 3, -1 / 3, 2.718281828459045, 3.141592653589793, 1.7976931348623157e308, 4.9406564584124654e-324,
    8.41e21, 1.2345678901234567e-5, 9.999999999999999e22, 123456789012345.67, 0.30000000000000004,
]
_long = random.Random(20260721)
for _ in range(120):
    _bits = _long.getrandbits(64)
    _x = struct.unpack("<d", struct.pack("<Q", _bits))[0]
    if _x == _x and abs(_x) != float("inf"):
        LONG_FLOATS.append(_x)
for _ in range(120):
    LONG_FLOATS.append(float(f"{_long.uniform(-1e9, 1e9):.17g}"))

# Floats that sit exactly halfway between two shortest candidates, where `repr` picks the even
# last digit (`787333115299540.25` is `.2`, not `.3`).
TIES = [
    787333115299540.25, 1059438285926254.25, -1425502010969177.25, 26363981746409.3125,
]
_ties = random.Random(20260722)
for _ in range(150):  # x.25 and x.75 in 2^50..2^52, x.125 to x.875 in 2^49..2^50
    _exp = _ties.randint(49, 52)
    _fractions = [0.125, 0.375, 0.625, 0.875, 0.25, 0.75] if _exp == 49 else [0.25, 0.75]
    TIES.append(_ties.randrange(2**_exp, 2 ** (_exp + 1)) + _ties.choice(_fractions))
for _ in range(150):  # a 16 or 17 digit mantissa times a power of ten
    TIES.append(float(f"{_ties.randrange(10**15, 10**17)}e{_ties.randint(-12, 3)}"))
for _ in range(100):  # an odd eighth of a number below 2^52, divided by a power of two
    _e = _ties.randint(40, 52)
    _m = _ties.randrange(2**_e, 2 ** (_e + 1))
    TIES.append((_m + _ties.choice([1, 3, 5, 7]) / 8) / _ties.choice([1, 1, 1, 8, 16]))

SMALL = SMALL + LONG_FLOATS + TIES


def holdable(value) -> bool:
    if isinstance(value, bool) or value is None or isinstance(value, str):
        return True
    if isinstance(value, int):
        return -(2**63) <= value <= 2**64 - 1
    if isinstance(value, float):
        return value == value and abs(value) != float("inf")
    if isinstance(value, list):
        return all(holdable(item) for item in value)
    return all(holdable(item) for item in value.values())


assert all(holdable(value) for value in SMALL)


def run(value):
    case = {"value": value, "str": str(value), "repr": repr(value), "truthy": bool(value)}
    if isinstance(value, str):
        case["strip"] = value.strip()
    try:
        case["int"] = {"ok": str(int(value))}
    except Exception as error:  # the class and message are what the Rust port must match
        case["int"] = {"error": {"class": type(error).__name__, "message": str(error)}}
    return case


cases = [run(value) for value in SMALL]
target = pathlib.Path(__file__).with_name("pyfmt_cases.json")
target.write_text(json.dumps(cases, ensure_ascii=True, allow_nan=False) + "\n", encoding="utf-8")
print(f"wrote {target} ({len(cases)} cases)")
