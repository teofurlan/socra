"""Exam mode on an Anki deck: import a real-format .apkg, pick a subdeck, ask its cards."""
from __future__ import annotations

import json
import random

from socra_server.adapters.deck_store import DeckStore
from socra_server.agent_app import AgentApp
from socra_server.agent_registry import BackendRegistry
from socra_server.deck_session import DeckSession
from socra_server.domain.agent import ReplyDone
from socra_server.domain.modes import get_mode
from socra_server.socra_tools import TOOL_SPECS, CallbackToolbox
from tests.apkg_builder import sample_package, write_apkg
from tests.test_agent_app import FakeChannel, FakeLoader
from tests.test_agent_mode import Convo, ModeBackend


async def _call(toolbox, tool: str, **args) -> dict | str:
    """Call a Socra tool the way a backend does: through its spec's handler."""
    spec = next(s for s in TOOL_SPECS if s.id == tool)
    text = await spec.handler(toolbox, args)
    try:
        return json.loads(text)
    except ValueError:
        return text


async def _exam_session(tmp_path, decks: DeckSession | None = None):
    backend = ModeBackend([Convo([[ReplyDone("Which deck?")]])])
    app = AgentApp(
        channel=FakeChannel(), registry=BackendRegistry([backend]), loader=FakeLoader(),
        folder_picker=lambda: None,
        decks=decks or DeckSession(DeckStore(tmp_path / "decks"), random.Random(5)),
    )
    await app.handle_start("fake", "small", str(tmp_path), mode="exam")
    await app._start_task
    return app, backend.opens[0]["toolbox"]


async def test_exam_mode_imports_a_real_format_deck_and_asks_its_cards(tmp_path):
    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    _, toolbox = await _exam_session(tmp_path)

    imported = await _call(toolbox, "import_deck", path=str(path))
    assert imported["status"] == "imported"
    assert imported["name"] == "Course" and imported["cards"] == 5
    assert {"path": "Course::Networks", "cards": 4} in imported["subdecks"]

    started = await _call(toolbox, "start_deck", deck=imported["deck"], subdeck="course::networks")
    assert started == {"status": "started", "deck": imported["deck"], "subdeck": "course::networks", "cards": 4}

    questions = set()
    for position in (1, 2, 3, 4):
        card = await _call(toolbox, "next_card")
        assert card["status"] == "card" and card["position"] == position and card["total"] == 4
        assert card["deck"].startswith("Course::Networks")
        questions.add(card["question"])
        await _call(toolbox, "record_exam_result", question=card["question"], verdict="correct", card=card["card"])
    # Only that subdeck (DNS below it included), never Course::Security's card.
    assert questions == {"What does DNS resolve?", "Which layer is TCP?", "[...] serves DNS", "Port 53 serves [protocol]"}

    finished = await _call(toolbox, "next_card")
    assert finished["status"] == "finished"
    assert finished["score"]["correct"] == 4


async def test_a_card_answered_wrong_is_asked_again_and_reaches_the_handoff_facts(tmp_path):
    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    app, toolbox = await _exam_session(tmp_path)
    deck = (await _call(toolbox, "import_deck", path=str(path)))["deck"]
    await _call(toolbox, "start_deck", deck=deck, subdeck="Course::Security")

    card = await _call(toolbox, "next_card")
    reply = await _call(toolbox, "record_exam_result", question=card["question"], verdict="incorrect",
                        note="said a router", card=card["card"])
    again = await _call(toolbox, "next_card")

    assert "asked again" in reply
    assert again["card"] == card["card"] and again["retry"] is True
    assert app._facts.exam_results == [("What is a firewall?", "incorrect", "said a router")]


async def test_card_images_come_with_a_src_the_image_primitive_accepts(tmp_path):
    from socra_server.domain.scene import IMAGE_SRC

    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    store = DeckStore(tmp_path / "decks")
    _, toolbox = await _exam_session(tmp_path, DeckSession(store, random.Random(0)))
    deck = (await _call(toolbox, "import_deck", path=str(path)))["deck"]
    await _call(toolbox, "start_deck", deck=deck, subdeck="Course::Networks")

    cards = [await _call(toolbox, "next_card") for _ in range(4)]
    tcp = next(c for c in cards if c["question"] == "Which layer is TCP?")

    assert tcp["question_images"] == [f"{deck}/m0.png"] and tcp["answer_images"] == [f"{deck}/m1.jpg"]
    assert all(IMAGE_SRC.fullmatch(src) for src in tcp["question_images"] + tcp["answer_images"])
    assert (store.root / deck / "media" / "m0.png").read_bytes() == b"\x89PNG fake"


async def test_importing_the_same_file_again_returns_the_same_deck(tmp_path):
    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    _, toolbox = await _exam_session(tmp_path)

    first = await _call(toolbox, "import_deck", path=str(path))
    second = await _call(toolbox, "import_deck", path=f'"{path}"')

    assert second["status"] == "already_imported" and second["deck"] == first["deck"]


async def test_bad_paths_and_unknown_subdecks_answer_with_an_error(tmp_path):
    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    (tmp_path / "notes.txt").write_text("x")
    _, toolbox = await _exam_session(tmp_path)

    assert (await _call(toolbox, "import_deck", path=str(tmp_path / "notes.txt")))["status"] == "error"
    missing = await _call(toolbox, "import_deck", path=str(tmp_path / "missing.apkg"))
    assert missing["status"] == "error" and "No file" in missing["message"]
    assert (await _call(toolbox, "start_deck", deck="0123456789abcdef"))["status"] == "error"
    deck = (await _call(toolbox, "import_deck", path=str(path)))["deck"]
    unknown = await _call(toolbox, "start_deck", deck=deck, subdeck="Course::Biology")
    assert unknown["status"] == "error" and "Course::Networks::DNS" in unknown["message"]
    assert (await _call(toolbox, "next_card"))["status"] == "no_exam"


async def test_a_new_session_forgets_the_deck_exam_in_progress(tmp_path):
    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    decks = DeckSession(DeckStore(tmp_path / "decks"), random.Random(0))
    app, toolbox = await _exam_session(tmp_path, decks)
    deck = (await _call(toolbox, "import_deck", path=str(path)))["deck"]
    await _call(toolbox, "start_deck", deck=deck)

    app.registry = BackendRegistry([ModeBackend([Convo([[ReplyDone("again")]])])])
    await app.handle_start("fake", "small", str(tmp_path), mode="exam")

    assert (await decks.next_card()).startswith('{"status": "no_exam"')


def test_only_exam_mode_offers_the_deck_tools_and_tells_how_to_use_them():
    exam = get_mode("exam")

    assert {"import_deck", "start_deck", "next_card"} <= exam.tools
    assert not {"import_deck", "start_deck", "next_card"} & get_mode("mentor").tools
    assert not {"import_deck", "start_deck", "next_card"} & get_mode("agent").tools
    assert "import_deck" in exam.instructions and "next_card" in exam.instructions


async def test_a_toolbox_without_decks_says_they_are_unavailable():
    async def noop(*_args):
        return "ok"

    toolbox = CallbackToolbox(
        switch=noop, record=noop, search=noop, play=noop, clear=noop, point=noop, show=noop, replay=noop,
    )

    assert await toolbox.next_card() == "Decks are not available in this session."
    assert await toolbox.record_exam_result("q", "correct", "", card="1") == "ok Decks are not available in this session."
