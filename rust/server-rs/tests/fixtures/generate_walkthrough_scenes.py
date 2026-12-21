"""Regenerates walkthrough_scenes.json: what the Python Scene returns for the scenes the runner tests use.

Run from the repository root with the server's interpreter and the server sources on the path
(`;` separates paths on Windows, `:` elsewhere):

    cd server && PYTHONPATH="src;." uv run --no-sync python ../rust/server-rs/tests/fixtures/generate_walkthrough_scenes.py

The values (title, objects_for_page(), each step's id and say, state_at(i)) are produced by the
Python original, never written by hand. `wav_base64` is tests.conftest.make_wav_bytes().
"""
import base64
import json
import pathlib

from socra_server.domain.scene import scene_from_walkthrough
from socra_server.domain.walkthrough import parse_walkthrough
from tests.conftest import make_wav_bytes

CODE = "a = 1\nb = 2\nc = a + b\nprint(c)"


def dump(scene) -> dict:
    return {
        "title": scene.title,
        "objects": scene.objects_for_page(),
        "steps": [{"id": step.id, "say": step.say} for step in scene.steps],
        "states": [scene.state_at(i) for i in range(len(scene.steps))],
    }


def focused(count: int):
    steps = [{"say": f"Step {i}.", "focus": {"lines": [i, i]}} for i in range(1, count + 1)]
    walkthrough, errors = parse_walkthrough(CODE, "python", steps)
    assert not errors
    return scene_from_walkthrough(walkthrough)


def unfocused():
    walkthrough, errors = parse_walkthrough(CODE, "", [{"say": "Overview."}])
    assert not errors
    return scene_from_walkthrough(walkthrough)


out = {
    "code": CODE,
    "wav_base64": base64.b64encode(make_wav_bytes()).decode(),
    "scenes": {"steps_1": dump(focused(1)), "steps_2": dump(focused(2)), "steps_3": dump(focused(3)), "no_focus": dump(unfocused())},
}
target = pathlib.Path(__file__).with_name("walkthrough_scenes.json")
target.write_text(json.dumps(out, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
print(f"wrote {target}")
