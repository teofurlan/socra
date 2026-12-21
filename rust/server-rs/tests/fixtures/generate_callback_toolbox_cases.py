"""Regenerates callback_toolbox_cases.json: what Python's CallbackToolbox answers, and which
callbacks and deck methods it calls in which order, for every method over every combination of
decks (none, accepting, refusing) and mode callback (none, exam, mentor, agent, empty text, None).

Run from the `server` directory with the server's interpreter (`;` separates paths on Windows,
`:` elsewhere); nothing in it depends on SOCRA_LANGUAGE:

    cd server && PYTHONPATH="src;." uv run --no-sync python ../rust/server-rs/tests/fixtures/generate_callback_toolbox_cases.py

Every value is produced by the Python original, never written by hand.
"""
import asyncio
import json
import pathlib

from socra_server.socra_tools import CallbackToolbox

log: list = []


def make(name, result):
    async def callback(*args):
        log.append([name, *args])
        return result

    return callback


async def search(query, limit):
    log.append(["search", query, limit])
    return [{"turn": 1, "role": "user", "snippet": "s"}]


class FakeDecks:
    def __init__(self, accepted):
        self.accepted = accepted

    async def grade(self, card_id, verdict, *, attempt=None):
        log.append(["decks.grade", card_id, verdict, attempt])
        return self.accepted, "graded" if self.accepted else "refused"

    async def import_deck(self, path):
        log.append(["decks.import_deck", path])
        return "imported"

    async def start_deck(self, deck_id, subdeck="", mode="review", new_limit=20):
        log.append(["decks.start_deck", deck_id, subdeck, mode, new_limit])
        return "started"

    async def next_card(self, skip=False, attempt=None):
        log.append(["decks.next_card", skip, attempt])
        return "card"


def toolbox(decks, mode):
    kwargs = {}
    if decks != "none":
        kwargs["decks"] = FakeDecks(decks == "accept")
    if mode != "unset":
        kwargs["mode"] = lambda: {"returns_none": None}.get(mode, mode)
    return CallbackToolbox(
        switch=make("switch", "switched"), record=make("record", "rec"), search=search, play=make("play", "played"),
        clear=make("clear", "cleared"), point=make("point", "pointed"), show=make("show", "shown"),
        replay=make("replay", "replayed"), **kwargs,
    )


CALLS = [
    ["switch_mode", "exam"],
    ["record_exam_result", "Q", "correct", "n"],
    ["record_exam_result", "Q", "partial", "n", "c1"],
    ["record_exam_result", "Q", "incorrect", "n", "c1", 3],
    ["import_deck", "/a.apkg"],
    ["start_deck", "d1"],
    ["start_deck", "d1", "Course::Net", "cram", 5],
    ["next_card"],
    ["next_card", True, 4],
    ["search_transcript", "auth", 2],
    ["present", {"title": "t"}],
    ["clear_scene"],
    ["point_at", [{"object": "src"}]],
    ["show_result", {"object": "t"}],
    ["replay_step", {"step": "s"}],
]
rows = []
for decks in ("none", "accept", "refuse"):
    for mode in ("unset", "exam", "mentor", "agent", "", "returns_none"):
        for method, *args in CALLS:
            log.clear()
            result = asyncio.run(getattr(toolbox(decks, mode), method)(*args))
            rows.append({
                "decks": decks, "mode": mode, "method": method, "args": args,
                "result": result if not isinstance(result, list) else {"hits": result}, "log": [list(entry) for entry in log],
            })

target = pathlib.Path(__file__).with_name("callback_toolbox_cases.json")
target.write_text(json.dumps(rows, ensure_ascii=True, separators=(",", ":")) + "\n", encoding="utf-8")
print(f"wrote {target} ({len(rows)} cases)")
