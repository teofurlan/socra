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
    assert started == {
        "status": "started", "deck": imported["deck"], "subdeck": "course::networks", "cards": 4,
        "mode": "review", "due": 0, "new": 4,
    }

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


async def test_card_images_come_as_deck_media_names_for_a_picture_primitive(tmp_path):
    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    store = DeckStore(tmp_path / "decks")
    _, toolbox = await _exam_session(tmp_path, DeckSession(store, random.Random(0)))
    deck = (await _call(toolbox, "import_deck", path=str(path)))["deck"]
    await _call(toolbox, "start_deck", deck=deck, subdeck="Course::Networks")

    cards = [await _call(toolbox, "next_card") for _ in range(4)]
    tcp = next(c for c in cards if c["question"] == "Which layer is TCP?")

    # The src form #156 proposes for a deck's media.
    assert tcp["question_images"] == [f"deck:{deck}/m0.png"] and tcp["answer_images"] == [f"deck:{deck}/m1.jpg"]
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


# --- Review findings (#154) ----------------------------------------------------------------------

async def test_grading_a_card_that_was_not_drawn_records_nothing(tmp_path):
    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    app, toolbox = await _exam_session(tmp_path)
    deck = (await _call(toolbox, "import_deck", path=str(path)))["deck"]
    await _call(toolbox, "start_deck", deck=deck, subdeck="Course::Security")
    card = await _call(toolbox, "next_card")

    await _call(toolbox, "record_exam_result", question=card["question"], verdict="correct", card=card["card"])
    again = await _call(toolbox, "record_exam_result", question=card["question"], verdict="correct", card=card["card"])
    unknown = await _call(toolbox, "record_exam_result", question="x", verdict="correct", card="12345")

    assert "already graded" in again and "not in this exam" in unknown
    assert app._facts.exam_results == [("What is a firewall?", "correct", "")]


async def test_an_unexpected_failure_while_reading_comes_back_as_an_error(tmp_path, monkeypatch):
    from socra_server import deck_session

    def broken(_path):
        raise RuntimeError("File is encrypted, password required")

    monkeypatch.setattr(deck_session, "read_apkg", broken)
    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    _, toolbox = await _exam_session(tmp_path)

    reply = await _call(toolbox, "import_deck", path=str(path))

    assert reply["status"] == "error" and "could not be imported" in reply["message"]


async def test_a_network_path_is_refused_without_opening_it(tmp_path):
    _, toolbox = await _exam_session(tmp_path)

    reply = await _call(toolbox, "import_deck", path=r"\\attacker\share\deck.apkg")

    assert reply["status"] == "error" and "network" in reply["message"]


async def test_the_source_is_opened_once_and_the_copy_is_what_is_hashed_and_read(tmp_path, monkeypatch):
    from pathlib import Path

    from socra_server import deck_session

    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    opened, read, opens_before_read = [], [], []
    real_open, real_read = Path.open, deck_session.read_apkg

    def counting_open(self, *args, **kwargs):
        if self == path:
            opened.append(self)
        return real_open(self, *args, **kwargs)

    def spying_read(source):
        read.append(source)
        opens_before_read.append(len(opened))
        # Swap the original after it was copied: the import must not notice or use it.
        path.write_bytes(b"something else entirely")
        return real_read(source)

    monkeypatch.setattr(Path, "open", counting_open)
    monkeypatch.setattr(deck_session, "read_apkg", spying_read)
    store = DeckStore(tmp_path / "decks")
    _, toolbox = await _exam_session(tmp_path, DeckSession(store, random.Random(0)))

    reply = await _call(toolbox, "import_deck", path=str(path))

    assert reply["status"] == "imported" and reply["cards"] == 5
    assert opens_before_read == [1] and len(opened) == 2  # the second is this test's own swap
    assert read and read[0] != path and not read[0].exists()
    assert store.load(reply["deck"]) is not None


async def test_a_package_over_the_size_limit_is_refused_while_it_is_copied(tmp_path, monkeypatch):
    from socra_server import deck_session

    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    monkeypatch.setattr(deck_session, "MAX_PACKAGE_BYTES", path.stat().st_size - 1)
    store = DeckStore(tmp_path / "decks")
    _, toolbox = await _exam_session(tmp_path, DeckSession(store, random.Random(0)))

    reply = await _call(toolbox, "import_deck", path=str(path))

    assert reply["status"] == "error" and "larger" in reply["message"]
    assert not any(store.root.iterdir())


async def test_two_imports_of_one_file_at_once_both_succeed(tmp_path):
    import asyncio

    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    decks = DeckSession(DeckStore(tmp_path / "decks"), random.Random(0))

    first, second = await asyncio.gather(decks.import_deck(str(path)), decks.import_deck(str(path)))

    statuses = sorted(json.loads(r)["status"] for r in (first, second))
    assert statuses == ["already_imported", "imported"]


def test_an_unreadable_deck_file_loads_as_missing(tmp_path):
    store = DeckStore(tmp_path)
    (tmp_path / "0123456789abcdef").mkdir()
    (tmp_path / "0123456789abcdef" / "deck.json").write_text("[]", encoding="utf-8")

    assert store.load("0123456789abcdef") is None


# --- Review findings (#154), second round --------------------------------------------------------

def _picture_package():
    from tests.apkg_builder import BASIC, Package

    package = Package(decks={1: "Default"})
    package.media = [("a.png", b"png"), ("evil.svg", b"<svg/>")]
    package.note(1, BASIC, ["Which shape?", '<img src="a.png">'], 1)
    package.note(2, BASIC, ['Where is it? <img src="evil.svg">', "Here"], 1)
    return package


async def _started(tmp_path, package, seed=0):
    path = write_apkg(package, tmp_path / "Deck.apkg")
    app, toolbox = await _exam_session(tmp_path, DeckSession(DeckStore(tmp_path / "decks"), random.Random(seed)))
    deck = (await _call(toolbox, "import_deck", path=str(path)))["deck"]
    await _call(toolbox, "start_deck", deck=deck)
    return app, toolbox


async def test_next_card_says_when_a_picture_was_lost_or_is_the_whole_answer(tmp_path):
    _, toolbox = await _started(tmp_path, _picture_package())

    cards = {c["question"]: c for c in [await _call(toolbox, "next_card") for _ in range(2)]}

    assert cards["Which shape?"]["answer_needs_picture"] is True
    assert cards["Which shape?"]["question_missing_images"] == 0
    assert cards["Where is it?"]["question_missing_images"] == 1
    assert cards["Where is it?"]["answer_needs_picture"] is False


async def test_a_card_whose_answer_is_only_a_picture_is_not_graded(tmp_path):
    app, toolbox = await _started(tmp_path, _picture_package())
    cards = [await _call(toolbox, "next_card") for _ in range(2)]
    picture = next(c for c in cards if c["answer_needs_picture"])

    reply = await _call(toolbox, "record_exam_result", question=picture["question"], verdict="correct",
                        card=picture["card"])

    assert "no text" in reply and app._facts.exam_results == []


async def test_a_verdict_for_an_earlier_ask_of_a_card_records_nothing(tmp_path):
    from tests.apkg_builder import BASIC, Package

    package = Package(decks={1: "Default"})
    package.note(1, BASIC, ["Only?", "Yes"], 1)
    app, toolbox = await _started(tmp_path, package)
    first = await _call(toolbox, "next_card")
    second = await _call(toolbox, "next_card")
    assert (first["attempt"], second["attempt"]) == (1, 2) and first["card"] == second["card"]

    late = await _call(toolbox, "record_exam_result", question="Only?", verdict="correct", card=first["card"],
                       attempt=first["attempt"])
    assert "earlier" in late and app._facts.exam_results == []

    await _call(toolbox, "record_exam_result", question="Only?", verdict="correct", card=second["card"],
                attempt=second["attempt"])
    assert app._facts.exam_results == [("Only?", "correct", "")]


async def test_a_verdict_without_an_attempt_still_grades_the_card(tmp_path):
    from tests.apkg_builder import BASIC, Package

    package = Package(decks={1: "Default"})
    package.note(1, BASIC, ["Only?", "Yes"], 1)
    app, toolbox = await _started(tmp_path, package)
    card = await _call(toolbox, "next_card")

    await _call(toolbox, "record_exam_result", question="Only?", verdict="correct", card=card["card"])

    assert app._facts.exam_results == [("Only?", "correct", "")]


def test_the_exam_prompt_and_tool_specs_cover_lost_pictures_and_attempts():
    text = get_mode("exam").instructions
    spec = next(s for s in TOOL_SPECS if s.id == "record_exam_result")

    assert "question_missing_images" in text and "answer_needs_picture" in text and "attempt" in text
    assert spec.schema["properties"]["attempt"]["type"] == "integer"


async def test_a_path_with_mixed_separators_is_a_network_path(tmp_path):
    _, toolbox = await _exam_session(tmp_path)

    for text in ("/\\host/share/deck.apkg", "\\/host/share/deck.apkg", "//host/share/deck.apkg"):
        reply = await _call(toolbox, "import_deck", path=text)
        assert reply["status"] == "error" and "network" in reply["message"], text


async def test_a_local_windows_path_is_not_taken_for_a_network_path(tmp_path, monkeypatch):
    from socra_server import deck_session

    monkeypatch.setattr(deck_session, "_drive_is_remote", lambda root: False)
    _, toolbox = await _exam_session(tmp_path)

    reply = await _call(toolbox, "import_deck", path="C:\\decks\\deck.apkg")

    assert "network" not in reply["message"]


async def test_a_mapped_network_drive_is_refused_before_the_file_is_touched(tmp_path, monkeypatch):
    from socra_server import deck_session

    seen = []
    monkeypatch.setattr(deck_session, "_drive_is_remote", lambda root: seen.append(root) or True)
    monkeypatch.setattr(deck_session, "read_apkg", lambda _: (_ for _ in ()).throw(AssertionError("opened")))
    _, toolbox = await _exam_session(tmp_path)

    reply = await _call(toolbox, "import_deck", path="Z:\\decks\\deck.apkg")

    assert reply["status"] == "error" and "network" in reply["message"]
    assert seen[0] == "Z:\\"


def test_a_resolved_unc_path_is_a_network_path(monkeypatch):
    from pathlib import Path

    from socra_server import deck_session

    monkeypatch.setattr(deck_session, "_resolved", lambda source: "\\\\host\\share\\deck.apkg")

    assert deck_session._on_network(Path("deck.apkg"))


async def test_next_card_never_reuses_an_attempt_across_exams(tmp_path):
    from tests.apkg_builder import BASIC, Package

    package = Package(decks={1: "Default"})
    package.note(1, BASIC, ["Only?", "Yes"], 1)
    path = write_apkg(package, tmp_path / "Deck.apkg")
    app, toolbox = await _exam_session(tmp_path, DeckSession(DeckStore(tmp_path / "decks"), random.Random(0)))
    deck = (await _call(toolbox, "import_deck", path=str(path)))["deck"]
    await _call(toolbox, "start_deck", deck=deck)
    first = await _call(toolbox, "next_card")
    await _call(toolbox, "start_deck", deck=deck)
    second = await _call(toolbox, "next_card")

    assert first["card"] == second["card"] and second["attempt"] != first["attempt"]
    late = await _call(toolbox, "record_exam_result", question="Only?", verdict="correct", card=first["card"],
                       attempt=first["attempt"])
    assert "earlier" in late and app._facts.exam_results == []
    await _call(toolbox, "record_exam_result", question="Only?", verdict="correct", card=second["card"],
                attempt=second["attempt"])
    assert app._facts.exam_results == [("Only?", "correct", "")]


async def test_the_subdeck_index_is_built_before_the_deck_is_saved(tmp_path, monkeypatch):
    from socra_server.domain import decks

    built = []
    real = decks._subdeck_counts
    monkeypatch.setattr(decks, "_subdeck_counts", lambda cards: built.append(1) or real(cards))
    store = DeckStore(tmp_path / "decks")
    real_save = store.save
    monkeypatch.setattr(store, "save", lambda deck, media: (built.append("save"), real_save(deck, media)))
    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    _, toolbox = await _exam_session(tmp_path, DeckSession(store, random.Random(0)))

    await _call(toolbox, "import_deck", path=str(path))

    assert built == [1, "save"]


# --- Review findings (#154), third round ---------------------------------------------------------

async def test_a_skip_names_the_draw_it_drops(tmp_path):
    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    _, toolbox = await _exam_session(tmp_path)
    deck = (await _call(toolbox, "import_deck", path=str(path)))["deck"]
    await _call(toolbox, "start_deck", deck=deck, subdeck="Course::Security")
    first = await _call(toolbox, "next_card")
    await _call(toolbox, "start_deck", deck=deck, subdeck="Course::Security")
    second = await _call(toolbox, "next_card")

    late = await _call(toolbox, "next_card", skip=True, attempt=first["attempt"])
    assert late["status"] == "error" and "earlier draw" in late["message"]
    right = await _call(toolbox, "next_card", skip=True, attempt=second["attempt"])
    assert right["status"] == "finished" and right["score"]["ungraded"] == 1


async def test_a_skip_whose_attempt_is_not_a_number_is_refused(tmp_path):
    _, toolbox = await _exam_session(tmp_path)

    assert "whole number" in await _call(toolbox, "next_card", skip=True, attempt="soon")


def test_the_deck_exam_prompt_tells_the_agent_to_pass_the_attempt_with_a_skip():
    assert "skip true and the card's attempt" in get_mode("exam").instructions


async def test_the_deck_exam_cannot_be_changed_from_another_mode(tmp_path):
    from tests.test_agent_mode import VALID, _switch

    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    exam_convo = Convo([[ReplyDone(VALID)]])
    backend = ModeBackend([exam_convo, Convo([[ReplyDone("ok")], [ReplyDone(VALID)]]), Convo([[ReplyDone("ok")]])])
    channel = FakeChannel()
    app = AgentApp(
        channel=channel, registry=BackendRegistry([backend]), loader=FakeLoader(),
        folder_picker=lambda: None, decks=DeckSession(DeckStore(tmp_path / "decks"), random.Random(5)),
    )
    await app.handle_start("fake", "small", str(tmp_path), mode="exam")
    await app._start_task
    toolbox = backend.opens[0]["toolbox"]
    deck = (await _call(toolbox, "import_deck", path=str(path)))["deck"]
    await _call(toolbox, "start_deck", deck=deck, subdeck="Course::Security")
    card = await _call(toolbox, "next_card")

    await _switch(app, channel, "mentor")
    assert backend.opens[1]["mode"].id == "mentor"
    refused = await _call(
        toolbox, "record_exam_result", question=card["question"], verdict="correct", card=card["card"],
        attempt=card["attempt"],
    )
    skipped = await _call(toolbox, "next_card", skip=True)

    assert "Exam mode" in refused and "Exam mode" in skipped
    assert app._facts.exam_results == []
    # The exam survives the detour: back in Exam mode the card is still waiting for its verdict.
    await _switch(app, channel, "exam")
    await _call(toolbox, "record_exam_result", question=card["question"], verdict="correct",
                card=card["card"], attempt=card["attempt"])
    assert app._facts.exam_results == [(card["question"], "correct", "")]
