"""Regenerates domain_texts_<lang>.json: the modes, the scene guide and the constants the Rust
port of `socra_tools` needs, as Python computes them (ADR-007: the texts depend on SOCRA_LANGUAGE).

Run from the `server` directory with the server's interpreter, once per language (`;` separates
paths on Windows, `:` elsewhere):

    cd server && SOCRA_LANGUAGE=en PYTHONPATH="src;." uv run --no-sync python ../rust/server-rs/tests/fixtures/generate_domain_texts.py
    cd server && SOCRA_LANGUAGE=es PYTHONPATH="src;." uv run --no-sync python ../rust/server-rs/tests/fixtures/generate_domain_texts.py

The file is named after the language the server resolved (`SPEECH_LANGUAGE`), so an unset or an
unknown SOCRA_LANGUAGE writes `domain_texts_en.json`, byte for byte the same as `SOCRA_LANGUAGE=en`
(checked by hand when the fixture was made). `resolve_language` is a pure function, so its cases
are in every file whatever the environment.

Every value is produced by the Python original, never written by hand.
"""
import json
import pathlib

from socra_server.domain import decks, modes, scene, scene_guide, speech

RESOLVE_INPUTS = [None, "", " ", "\t\n", "en", "EN", "En", " en ", "es", "ES", "Es", " es\u00a0", "\x1ces\x1f",
                  "fr", "xx", "e s", "eng", "spanish", "\u00e9s", "es\x00"]
GET_MODE_INPUTS = ["agent", "mentor", "exam", "Agent", "poet", "", " exam", "it's", 'say "hi"', "caf\u00e9", "a\nb", "\u0378", "x" * 300]
SCENE_GUIDE_INPUTS = ["code", "concept", "", "poem", "CODE", " code", "code ", "it's", 'a"b', "\u00e9", "\x00", "\U0001f600", "x" * 50]

language = speech.SPEECH_LANGUAGE
out = {
    "language": language,
    "language_name": speech.SPEECH_LANGUAGE_NAME,
    "resolve_language": [{"input": value, "code": speech.resolve_language(value).code} for value in RESOLVE_INPUTS],
    "voice_rules": modes.VOICE_RULES,
    "plain_agent_instructions": modes.PLAIN_AGENT_INSTRUCTIONS,
    "tool_ids": {
        name: getattr(modes, name)
        for name in ("SWITCH_MODE", "SEARCH_TRANSCRIPT", "RECORD_EXAM_RESULT", "PRESENT", "CLEAR_SCENE", "POINT_AT",
                     "SHOW_RESULT", "REPLAY_STEP", "SCENE_GUIDE_TOOL", "IMPORT_DECK", "START_DECK", "NEXT_CARD")
    },
    "default_mode": modes.DEFAULT_MODE,
    "modes": [
        {
            "key": key,
            "id": mode.id,
            "label": mode.label,
            "instructions": mode.instructions,
            "tools": sorted(mode.tools),
            "opening": mode.opening,
            "after_pending": mode.after_pending,
        }
        for key, mode in modes.MODES.items()
    ],
    "scene": {
        "PRESENT_PURPOSE": scene.PRESENT_PURPOSE,
        "PRESENT_SUMMARY": scene.PRESENT_SUMMARY,
        "SCENE_GUIDE": scene.SCENE_GUIDE,
    },
    "decks": {"DEFAULT_NEW_LIMIT": decks.DEFAULT_NEW_LIMIT, "MAX_NEW_LIMIT": decks.MAX_NEW_LIMIT},
    "scene_guide": {
        "topics": list(scene_guide.TOPICS),
        "authoring": scene_guide.AUTHORING,
        "advice": scene_guide.ADVICE,
        "examples": {topic: json.dumps(example, separators=(",", ":")) for topic, example in scene_guide.EXAMPLES.items()},
        "outputs": [{"topic": topic, "text": scene_guide.scene_guide(topic)} for topic in SCENE_GUIDE_INPUTS],
    },
}

get_mode_cases = []
for value in GET_MODE_INPUTS:
    try:
        modes.get_mode(value)
        get_mode_cases.append({"input": value, "ok": True})
    except modes.UnknownMode as error:
        get_mode_cases.append({"input": value, "ok": False, "message": str(error)})
out["get_mode"] = get_mode_cases

target = pathlib.Path(__file__).with_name(f"domain_texts_{language}.json")
target.write_text(json.dumps(out, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
print(f"wrote {target}")
