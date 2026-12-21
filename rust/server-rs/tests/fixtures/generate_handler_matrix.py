"""Regenerates handler_matrix_<lang>.json: what every Socra tool handler does in Python over a
matrix of agent-supplied arguments, against a recording fake toolbox.

Run from the `server` directory with the server's interpreter, once per language (`;` separates
paths on Windows, `:` elsewhere):

    cd server && SOCRA_LANGUAGE=en PYTHONPATH="src;." uv run --no-sync python ../rust/server-rs/tests/fixtures/generate_handler_matrix.py
    cd server && SOCRA_LANGUAGE=es PYTHONPATH="src;." uv run --no-sync python ../rust/server-rs/tests/fixtures/generate_handler_matrix.py

Only the scene_guide handler's output depends on the language, hence one file per language.

Each case holds the handler id, the arguments (JSON), the hits the fake search returns, what the
handler returned (`result.ok`) or the exception class and message it raised (`result.error`), and
the toolbox calls it made, in order, as `[method, arg, ...]` with every default filled in.

Values Rust cannot represent are kept as cases with `representable: false` (`args` is null and
`args_repr` is Python's repr of them): `serde_json` reads an int outside `i64::MIN..=u64::MAX`
as a rounded float, and rejects NaN and Infinity. A recorded int beyond i64 at the top level of a call is written as
`{"$bigint": "<digits>"}` and the case has `beyond_i64: true`: the Rust port takes `i64`
(see README, "Differences from Python"). A bool search `limit` is recorded as 0 or 1 for the same
reason.

Every value is produced by the Python original, never written by hand.
"""
import asyncio
import json
import pathlib

from socra_server.adapters.transcript_store import TranscriptHit
from socra_server.domain.speech import SPEECH_LANGUAGE
from socra_server.socra_tools import TOOL_SPECS

I64_MIN, I64_MAX, U64_MAX = -(2**63), 2**63 - 1, 2**64 - 1
MISSING = object()


class RecordingToolbox:
    def __init__(self, hits):
        self.calls: list = []
        self.hits = hits

    async def switch_mode(self, target):
        self.calls.append(["switch_mode", target])
        return "ret:switch_mode"

    async def record_exam_result(self, question, verdict, note, card="", attempt=None):
        self.calls.append(["record_exam_result", question, verdict, note, card, attempt])
        return "ret:record_exam_result"

    async def import_deck(self, path):
        self.calls.append(["import_deck", path])
        return "ret:import_deck"

    async def start_deck(self, deck, subdeck="", mode="review", new_limit=20):
        self.calls.append(["start_deck", deck, subdeck, mode, new_limit])
        return "ret:start_deck"

    async def next_card(self, skip=False, attempt=None):
        self.calls.append(["next_card", skip, attempt])
        return "ret:next_card"

    async def search_transcript(self, query, limit):
        self.calls.append(["search_transcript", query, int(limit) if isinstance(limit, bool) else limit])
        return [TranscriptHit(**hit) for hit in self.hits]

    async def present(self, scene):
        self.calls.append(["present", scene])
        return "ret:present"

    async def clear_scene(self):
        self.calls.append(["clear_scene"])
        return "ret:clear_scene"

    async def point_at(self, targets):
        self.calls.append(["point_at", targets])
        return "ret:point_at"

    async def show_result(self, args):
        self.calls.append(["show_result", args])
        return "ret:show_result"

    async def replay_step(self, args):
        self.calls.append(["replay_step", args])
        return "ret:replay_step"


def representable(value) -> bool:
    if value is None or isinstance(value, (bool, str)):
        return True
    if isinstance(value, int):
        return I64_MIN <= value <= U64_MAX
    if isinstance(value, float):
        return value == value and value not in (float("inf"), float("-inf"))
    if isinstance(value, list):
        return all(representable(item) for item in value)
    if isinstance(value, dict):
        return all(isinstance(key, str) and representable(item) for key, item in value.items())
    raise TypeError(type(value))


def encode_call(call):
    """A call as JSON: a top-level int beyond i64 becomes {"$bigint": digits}."""
    out, beyond = [], False
    for item in call:
        if isinstance(item, int) and not isinstance(item, bool) and not I64_MIN <= item <= I64_MAX:
            out.append({"$bigint": str(item)})
            beyond = True
        else:
            out.append(item)
    return out, beyond


# --- the argument values -----------------------------------------------------------------------------

BIG = [2**31, 2**53, I64_MAX, 2**63, I64_MIN, I64_MIN - 1, U64_MAX, 2**64, 2**70, -(2**70)]
NUMBERS = [
    MISSING, None, "", " ", 0, 1, -1, 7, 42, "7", " 7 ", "7_0", "x", "7x", "٣", "１２", "1e3", "0x10", "+5", "-0",
    "- 5", "\xa07\u3000", "\x1c7", "7\x1f", True, False, 2.9, -2.9, 0.5, 1e20, -1e20, 9.3e18, -9.3e18, 1e308,
    [], [1], {}, {"a": 1}, "9" * 30, "-" + "9" * 30,
    float("inf"), float("-inf"), float("nan"),
] + BIG
TEXTS = [
    MISSING, None, "", " ", "a", "  padded  ", "it's", 'say "hi"', "é😀", "\x00", "a\nb", "\u0378", 0, 1, -1, 1.5, 1e16,
    1e-5, 0.0, True, False, [], ["a"], [None, True, 1.5, "it's"], {}, {"a": 1}, {"k": ["v", {"n": None}]},
    "x" * 300, 2**63, 2**70,
]
CARDS = [
    MISSING, None, "", " ", "c1", " c1 ", "c\u00a01", "\xa0\u3000", "\x1c", "\x1cc1\x1f", "\x851\x85", 0, 0.0, -0.0, False, True,
    1, 1.5, [], ["x"], {}, {"a": 1}, "é", "a\nb",
]
VERDICTS = [MISSING, None, "", "correct", "partial", "incorrect", "Correct", " correct", "correct ", "great", True, 1,
            ["correct"], {"v": "correct"}]
HITS = [
    [],
    [{"turn": 3, "role": "agent", "snippet": "we chose Auth0"}],
    [{"turn": 0, "role": "user", "snippet": "h\u00e9llo\nworld"}, {"turn": 12, "role": "agent", "snippet": ""}],
]
ANY_VALUES = [MISSING, None, {}, [], "s", "", 0, 1, True, False, 1.5, {"a": [1, {"b": None}]}, [{"object": "src", "lines": [1, 2]}],
              [1, 2], "é", 2**63]
DICTS = [
    {}, {"x": 1}, {"object": "t", "op": {"action": "insert", "params": {"key": 7}}}, {"object": None}, {"a": [1, {"b": None}]},
    {"step": "sum", "say": "New words.", "targets": [{"object": "src"}]}, {"say": "é", "targets": None}, {"k": 2**63, "f": 1e16},
]
SKIPS = [MISSING, True, False, None, 1, 0, "true", "True", "", [], [True], {}, 1.0]
TOPICS = [MISSING, None, "", "code", "concept", "poem", "CODE", " code", "code ", 3, 1.5, True, False, ["code"],
          {"topic": "code"}, "it's", 'a"b', "é", "\x00", "x" * 300]


def build(**pairs):
    return {key: value for key, value in pairs.items() if value is not MISSING}


def cases():
    out = []

    def add(handler, args, hits=()):
        out.append((handler, args, list(hits)))

    for text in TEXTS:
        add("switch_mode", build(mode=text))
        add("import_deck", build(path=text))
    add("switch_mode", {})
    add("switch_mode", {"mode": "exam", "extra": 1})
    add("import_deck", {})

    # record_exam_result: verdict, then the text fields, then the card, then the attempt.
    base = {"question": "Q", "verdict": "partial", "note": "n"}
    for verdict in VERDICTS:
        add("record_exam_result", build(question="Q", verdict=verdict, note="n"))
        add("record_exam_result", build(question="Q", verdict=verdict, note="n", card="c1", attempt=3))
    for text in TEXTS:
        add("record_exam_result", build(question=text, verdict="correct", note="n"))
        add("record_exam_result", build(question="Q", verdict="correct", note=text))
        add("record_exam_result", build(question=text, verdict="incorrect", note=text, card="c1"))
    add("record_exam_result", {})
    add("record_exam_result", {"verdict": "correct"})
    for card in CARDS:
        add("record_exam_result", build(**base, card=card))
        add("record_exam_result", build(**base, card=card, attempt=2))
        add("record_exam_result", build(**base, card=card, attempt="soon"))
    for attempt in NUMBERS:
        add("record_exam_result", build(**base, card="c1", attempt=attempt))
        add("record_exam_result", build(**base, attempt=attempt))
        add("record_exam_result", build(question=MISSING, verdict="correct", card=" c9 ", attempt=attempt))

    # start_deck
    for text in TEXTS:
        add("start_deck", build(deck=text))
        add("start_deck", build(deck="d", subdeck=text))
        add("start_deck", build(deck="d", mode=text))
    for number in NUMBERS:
        add("start_deck", build(deck="d", new_limit=number))
    add("start_deck", {"deck": "d", "new_limit": "9" * 4301})
    add("record_exam_result", {"question": "Q", "verdict": "correct", "card": "c1", "attempt": "9" * 4301})
    add("start_deck", {})
    add("start_deck", {"deck": "d", "subdeck": "Course::Net", "mode": "cram", "new_limit": 5})

    # next_card
    for skip in SKIPS:
        add("next_card", build(skip=skip))
        add("next_card", build(skip=skip, attempt=4))
    for number in NUMBERS:
        add("next_card", build(skip=True, attempt=number))
        add("next_card", build(attempt=number))
    add("next_card", {})
    add("next_card", {"skip": True})

    # search_transcript
    for text in TEXTS:
        add("search_transcript", build(query=text), HITS[1])
    for number in NUMBERS:
        add("search_transcript", build(query="auth", limit=number), HITS[1])
    for hits in HITS:
        add("search_transcript", {"query": "x"}, hits)
        add("search_transcript", {"query": "x", "limit": 2}, hits)
    add("search_transcript", {}, HITS[2])

    # present, clear_scene, point_at, show_result, replay_step
    for value in ANY_VALUES:
        add("present", build(scene=value))
        add("point_at", build(targets=value))
    for args in DICTS:
        add("show_result", args)
        add("replay_step", args)
        add("clear_scene", args)
    add("clear_scene", {})

    # scene_guide
    for topic in TOPICS:
        add("scene_guide", build(topic=topic))
    add("scene_guide", {})
    add("scene_guide", {"topic": "code", "extra": 1})
    return out


specs = {spec.id: spec for spec in TOOL_SPECS}
rows = []
for number, (handler, args, hits) in enumerate(cases()):
    toolbox = RecordingToolbox(hits)
    try:
        result = {"ok": asyncio.run(specs[handler].handler(toolbox, args))}
    except Exception as error:  # the class and message are what the Rust port must match
        result = {"error": {"class": type(error).__name__, "message": str(error)}}
    calls, beyond = [], False
    for call in toolbox.calls:
        encoded, call_beyond = encode_call(call)
        calls.append(encoded)
        beyond = beyond or call_beyond
    ok = representable(args)
    rows.append({
        "id": number,
        "handler": handler,
        "args": args if ok else None,
        "args_repr": repr(args),
        "representable": ok,
        "hits": hits,
        "result": result,
        "calls": calls,
        "beyond_i64": beyond,
    })

out = {"language": SPEECH_LANGUAGE, "cases": rows}
target = pathlib.Path(__file__).with_name(f"handler_matrix_{SPEECH_LANGUAGE}.json")
target.write_text(json.dumps(out, ensure_ascii=True, allow_nan=False, separators=(",", ":")) + "\n", encoding="utf-8")
print(f"wrote {target} ({len(rows)} cases, {sum(not r['representable'] for r in rows)} unrepresentable, "
      f"{sum(r['beyond_i64'] for r in rows)} beyond i64)")
