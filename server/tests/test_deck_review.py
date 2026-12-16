"""Spaced repetition inside the deck exam: review and cram modes, scheduling and persistence."""
from __future__ import annotations

import dataclasses
import json
import random
from datetime import datetime, timedelta, timezone

import pytest
from fsrs import Scheduler

from socra_server.adapters.deck_store import DeckStore
from socra_server.adapters.fsrs_scheduler import FsrsScheduler, due_at
from socra_server.adapters.review_file import ReviewFile
from socra_server.deck_session import DeckSession
from tests.apkg_builder import sample_package, write_apkg
from tests.test_deck_exam_mode import _call, _exam_session

T0 = datetime(2026, 1, 5, 9, 0, tzinfo=timezone.utc)


class Clock:
    def __init__(self) -> None:
        self.now = T0

    def __call__(self) -> datetime:
        return self.now


def _session(tmp_path, clock: Clock | None = None) -> tuple[DeckSession, Clock]:
    clock = clock or Clock()
    session = DeckSession(
        DeckStore(tmp_path / "decks"), random.Random(1), clock=clock,
        scheduler=FsrsScheduler(Scheduler(enable_fuzzing=False)),
    )
    return session, clock


async def _import(session: DeckSession, tmp_path) -> str:
    path = write_apkg(sample_package(), tmp_path / "Course.apkg")
    return json.loads(await session.import_deck(str(path)))["deck"]


def _reviews(session: DeckSession, deck: str) -> dict:
    return ReviewFile(session.store.reviews_path(deck)).read()


async def _draw(session: DeckSession) -> dict:
    return json.loads(await session.next_card())


async def _answer_all(session: DeckSession, verdict: str = "correct") -> list[str]:
    asked = []
    while (card := await _draw(session))["status"] == "card":
        asked.append(card["card"])
        accepted, _ = await session.grade(card["card"], verdict)
        assert accepted
    return asked


def _deck_order(session: DeckSession, deck: str) -> list[str]:
    return [card.id for card in session.store.load(deck).cards]


async def test_a_fresh_deck_asks_new_cards_in_deck_order_up_to_the_limit(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)

    started = json.loads(await session.start_deck(deck, new_limit=3))

    assert started["status"] == "started" and started["mode"] == "review"
    assert (started["cards"], started["due"], started["new"]) == (3, 0, 3)
    asked = [(await _draw(session))["card"] for _ in range(3)]
    assert asked == _deck_order(session, deck)[:3]


async def test_the_new_limit_is_capped_and_never_negative(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)

    assert json.loads(await session.start_deck(deck, new_limit=-4))["status"] == "nothing_due"
    assert json.loads(await session.start_deck(deck, new_limit=10**9))["new"] == 5


async def test_answers_schedule_their_cards_and_correct_is_due_later_than_partial(tmp_path):
    session, clock = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck)
    ids = [(await _draw(session))["card"] for _ in range(1)]
    first = ids[0]
    await session.grade(first, "correct")
    second = (await _draw(session))["card"]
    await session.grade(second, "partial")
    third = (await _draw(session))["card"]
    await session.grade(third, "incorrect")

    reviews = _reviews(session, deck)

    assert set(reviews) == {first, second, third}
    assert due_at(reviews[first]) > due_at(reviews[second]) > due_at(reviews[third]) > clock.now


async def test_a_missed_card_asked_again_in_the_same_exam_is_not_reviewed_twice(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, subdeck="Course::Networks")
    missed = (await _draw(session))["card"]
    await session.grade(missed, "incorrect")
    after_first = _reviews(session, deck)[missed]

    while (card := await _draw(session))["card"] != missed:
        await session.grade(card["card"], "correct")
    assert card["retry"] is True
    accepted, _ = await session.grade(missed, "correct")

    assert accepted and _reviews(session, deck)[missed] == after_first


async def test_a_skipped_card_keeps_no_schedule(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, new_limit=2)
    skipped = (await _draw(session))["card"]
    graded = json.loads(await session.next_card(skip=True))["card"]
    await session.grade(graded, "correct")

    assert set(_reviews(session, deck)) == {graded} and skipped != graded


async def test_a_later_session_asks_due_cards_first_then_new_ones(tmp_path):
    session, clock = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, new_limit=2)
    reviewed = await _answer_all(session)
    clock.now = T0 + timedelta(days=1)

    started = json.loads(await session.start_deck(deck, new_limit=1))

    assert (started["due"], started["new"], started["cards"]) == (2, 1, 3)
    asked = [(await _draw(session))["card"] for _ in range(3)]
    assert asked[:2] == reviewed and asked[2] == _deck_order(session, deck)[2]


async def test_when_nothing_is_due_the_exam_does_not_start_and_says_when_it_will_be(tmp_path):
    session, clock = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, subdeck="Course::Security")
    (only,) = await _answer_all(session)
    due = due_at(_reviews(session, deck)[only])
    clock.now = T0 + timedelta(minutes=1)

    reply = json.loads(await session.start_deck(deck, subdeck="Course::Security"))

    assert reply["status"] == "nothing_due" and reply["cards"] == 1
    assert datetime.fromisoformat(reply["next_due"]) == due
    assert "cram" in reply["message"]
    assert json.loads(await session.next_card())["status"] == "no_exam"


async def test_cram_asks_every_card_and_never_writes_a_schedule(tmp_path):
    session, clock = _session(tmp_path)
    deck = await _import(session, tmp_path)

    started = json.loads(await session.start_deck(deck, mode="cram"))
    await _answer_all(session, "incorrect")

    assert started["mode"] == "cram" and started["cards"] == 5
    assert not session.store.reviews_path(deck).exists()

    await session.start_deck(deck, subdeck="Course::Security")
    await _answer_all(session)
    before = session.store.reviews_path(deck).read_text(encoding="utf-8")
    clock.now = T0 + timedelta(days=30)
    await session.start_deck(deck, mode="cram")
    await _answer_all(session, "incorrect")
    assert session.store.reviews_path(deck).read_text(encoding="utf-8") == before


async def test_an_unknown_mode_is_an_error(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)

    reply = json.loads(await session.start_deck(deck, mode="binge"))

    assert reply["status"] == "error" and "review" in reply["message"] and "cram" in reply["message"]


async def test_finishing_a_review_session_reports_the_cards_due_tomorrow(tmp_path):
    session, clock = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, new_limit=3)
    await _answer_all(session)

    finished = await _draw(session)

    assert finished["status"] == "finished" and finished["score"]["correct"] == 3
    assert finished["due_tomorrow"] == 3

    clock.now = T0 + timedelta(days=1)
    await session.start_deck(deck, mode="cram")
    await _answer_all(session)
    assert "due_tomorrow" not in await _draw(session)


async def test_a_review_file_of_invalid_utf8_starts_new_and_still_reports_the_score(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, new_limit=2)
    await _answer_all(session)
    session.store.reviews_path(deck).write_bytes(b"\xff\xfe")

    started = json.loads(await session.start_deck(deck, new_limit=2))
    assert (started["status"], started["due"], started["new"]) == ("started", 0, 2)
    reply = json.loads(await session.next_card(skip=True))
    while reply["status"] == "card":
        reply = json.loads(await session.next_card(skip=True))

    assert reply["status"] == "finished" and "score" in reply


async def test_the_score_survives_an_unreadable_review_state_at_the_end(tmp_path, monkeypatch):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, new_limit=1)
    card = (await _draw(session))["card"]
    assert (await session.grade(card, "correct"))[0]

    def unreadable(self):
        raise UnicodeDecodeError("utf-8", b"\xff", 0, 1, "invalid start byte")

    monkeypatch.setattr(ReviewFile, "read", unreadable)

    finished = await _draw(session)

    assert finished["status"] == "finished" and finished["score"]["correct"] == 1
    assert "due_tomorrow" not in finished


async def test_review_state_survives_a_restart_and_a_session_reset(tmp_path):
    session, clock = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, new_limit=2)
    await _answer_all(session)
    clock.now = T0 + timedelta(days=1)

    session.reset()
    restarted, _ = _session(tmp_path, clock)

    for each in (session, restarted):
        started = json.loads(await each.start_deck(deck, new_limit=0))
        assert (started["due"], started["new"]) == (2, 0)


async def test_an_agent_app_session_reset_keeps_the_review_state(tmp_path):
    from socra_server.agent_registry import BackendRegistry
    from tests.test_agent_mode import Convo, ModeBackend
    from socra_server.domain.agent import ReplyDone

    session, clock = _session(tmp_path)
    app, toolbox = await _exam_session(tmp_path, session)
    deck = await _import(session, tmp_path)
    await _call(toolbox, "start_deck", deck=deck, new_limit=1)
    card = await _call(toolbox, "next_card")
    await _call(toolbox, "record_exam_result", question=card["question"], verdict="correct", card=card["card"])

    app.registry = BackendRegistry([ModeBackend([Convo([[ReplyDone("again")]])])])
    await app.handle_start("fake", "small", str(tmp_path), mode="exam")
    await app._start_task
    clock.now = T0 + timedelta(days=1)

    started = json.loads(await session.start_deck(deck, new_limit=0))

    assert (started["due"], started["new"]) == (1, 0)


async def test_importing_the_same_package_again_keeps_its_reviews(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, new_limit=1)
    await _answer_all(session)
    kept = session.store.reviews_path(deck).read_text(encoding="utf-8")

    again = json.loads(await session.import_deck(str(tmp_path / "Course.apkg")))
    assert again["status"] == "already_imported"

    # A deck file that went bad is imported afresh, and the folder rewrite keeps the reviews.
    (session.store.reviews_path(deck).parent / "deck.json").write_text("[]", encoding="utf-8")
    reimported = json.loads(await session.import_deck(str(tmp_path / "Course.apkg")))
    assert reimported["status"] == "imported"
    assert session.store.reviews_path(deck).read_text(encoding="utf-8") == kept


async def test_a_schedule_that_cannot_be_saved_still_grades_the_card(tmp_path, monkeypatch):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, new_limit=1)
    card = await _draw(session)

    def failing(self, card_id, schedule):
        raise OSError("disk full")

    monkeypatch.setattr(ReviewFile, "update", failing)
    accepted, text = await session.grade(card["card"], "correct")

    assert accepted and "could not be saved" in text
    assert (await _draw(session))["score"]["correct"] == 1


async def test_a_refused_grade_does_not_write_a_schedule(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, new_limit=1)
    card = await _draw(session)
    again = await _draw(session)  # drawn again without a verdict: now the second ask
    assert again["card"] == card["card"] and again["attempt"] == 2

    accepted, text = await session.grade(card["card"], "correct", attempt=1)

    assert not accepted and "earlier" in text
    assert _reviews(session, deck) == {}
    accepted, _ = await session.grade(card["card"], "correct", attempt=2)
    assert accepted and list(_reviews(session, deck)) == [card["card"]]


async def test_a_card_whose_answer_has_no_text_is_refused_and_not_scheduled(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, new_limit=1)
    card = await _draw(session)
    session._exam._cards[card["card"]] = dataclasses.replace(session._exam._cards[card["card"]], answer="")

    accepted, text = await session.grade(card["card"], "correct")

    assert not accepted and "no text" in text
    assert _reviews(session, deck) == {}


async def test_start_deck_tool_takes_mode_and_new_limit(tmp_path):
    session, _ = _session(tmp_path)
    app, toolbox = await _exam_session(tmp_path, session)
    deck = await _import(session, tmp_path)

    review = await _call(toolbox, "start_deck", deck=deck, new_limit=2)
    cram = await _call(toolbox, "start_deck", deck=deck, mode="cram", new_limit="junk")
    default = await _call(toolbox, "start_deck", deck=deck, new_limit="junk")

    assert (review["mode"], review["new"], review["cards"]) == ("review", 2, 2)
    assert cram["mode"] == "cram" and cram["cards"] == 5
    assert default["new"] == 5


def test_the_tool_specs_and_the_exam_prompt_describe_review_and_cram():
    from socra_server.domain.modes import get_mode
    from socra_server.socra_tools import TOOL_SPECS

    start = next(spec for spec in TOOL_SPECS if spec.id == "start_deck")
    draw = next(spec for spec in TOOL_SPECS if spec.id == "next_card")
    properties = start.schema["properties"]
    prompt = get_mode("exam").instructions

    assert properties["mode"]["enum"] == ["review", "cram"] and properties["new_limit"]["type"] == "integer"
    assert "nothing_due" in start.description and "due_tomorrow" in draw.description
    assert "nothing_due" in prompt and "cram" in prompt and "due tomorrow" in prompt


def _seed(session: DeckSession, deck: str, card_id: str, verdict: str, at: datetime) -> dict:
    """Store the schedule of one answer given at ``at``, as an earlier session would have."""
    schedule = session._scheduler.review(None, verdict, at)
    ReviewFile(session.store.reviews_path(deck)).update(card_id, schedule)
    return schedule


def _ids_in(session: DeckSession, deck: str, subdeck: str) -> list[str]:
    return [card.id for card in session.store.load(deck).cards_in(subdeck)]


def _naive(session: DeckSession) -> dict:
    schedule = session._scheduler.review(None, "correct", T0)
    schedule["due"] = schedule["due"].replace("+00:00", "")
    return schedule


async def test_a_naive_due_datetime_counts_as_a_new_card_everywhere(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    (only,) = _ids_in(session, deck, "Course::Security")
    session.store.reviews_path(deck).write_text(
        json.dumps({only: _naive(session)}), encoding="utf-8",
    )

    started = json.loads(await session.start_deck(deck, subdeck="Course::Security"))
    assert (started["status"], started["due"], started["new"]) == ("started", 0, 1)
    assert (await _draw(session))["card"] == only
    await session.grade(only, "correct")
    assert due_at(_reviews(session, deck)[only]) > T0

    session.store.reviews_path(deck).write_text(
        json.dumps({only: _naive(session)}), encoding="utf-8",
    )
    nothing = json.loads(await session.start_deck(deck, subdeck="Course::Security", new_limit=0))
    assert (nothing["status"], nothing["new_cards"], nothing["next_due"]) == ("nothing_due", 1, None)


async def test_a_malformed_schedule_counts_as_new_when_nothing_is_due(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    ids = _ids_in(session, deck, "Course::Networks")
    session.store.reviews_path(deck).write_text(
        json.dumps({ids[0]: {"bogus": 1}, ids[1]: {"due": "not a date"}}), encoding="utf-8",
    )

    reply = json.loads(await session.start_deck(deck, subdeck="Course::Networks", new_limit=0))

    assert reply["status"] == "nothing_due"
    assert (reply["cards"], reply["new_cards"], reply["next_due"]) == (len(ids), len(ids), None)


async def test_a_failed_save_of_the_first_grade_is_retried_by_a_later_accepted_grade(tmp_path, monkeypatch):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, subdeck="Course::Security")
    card = (await _draw(session))["card"]
    real_update = ReviewFile.update
    calls = []

    def flaky(self, card_id, schedule):
        calls.append(card_id)
        if len(calls) == 1:
            raise OSError("disk full")
        return real_update(self, card_id, schedule)

    monkeypatch.setattr(ReviewFile, "update", flaky)

    accepted, text = await session.grade(card, "incorrect")
    assert accepted and "could not be saved" in text and _reviews(session, deck) == {}
    again = await _draw(session)
    assert again["card"] == card and again["retry"] is True
    accepted, text = await session.grade(card, "correct")

    assert accepted and "could not be saved" not in text
    assert calls == [card, card] and set(_reviews(session, deck)) == {card}
    assert (await _draw(session))["status"] == "finished"
    assert calls == [card, card]


async def test_a_card_whose_schedule_was_saved_is_not_scheduled_again_on_a_retry(tmp_path, monkeypatch):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, subdeck="Course::Security")
    card = (await _draw(session))["card"]
    real_update = ReviewFile.update
    calls = []
    monkeypatch.setattr(ReviewFile, "update", lambda self, c, s: calls.append(c) or real_update(self, c, s))

    await session.grade(card, "incorrect")
    await _draw(session)
    await session.grade(card, "correct")

    assert calls == [card]


async def test_a_card_requeued_without_a_grade_gets_one_schedule(tmp_path, monkeypatch):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, subdeck="Course::Security")
    card = (await _draw(session))["card"]
    again = await _draw(session)
    assert again["card"] == card
    real_update = ReviewFile.update
    calls = []
    monkeypatch.setattr(ReviewFile, "update", lambda self, c, s: calls.append(c) or real_update(self, c, s))

    await session.grade(card, "correct")

    assert calls == [card] and set(_reviews(session, deck)) == {card}
    assert (await _draw(session))["status"] == "finished"


async def test_a_missed_card_is_asked_again_and_is_due_within_the_session(tmp_path):
    session, clock = _session(tmp_path)
    deck = await _import(session, tmp_path)
    await session.start_deck(deck, subdeck="Course::Security")
    card = (await _draw(session))["card"]

    await session.grade(card, "incorrect")

    again = await _draw(session)
    assert again["status"] == "card" and again["card"] == card and again["retry"] is True
    assert clock.now < due_at(_reviews(session, deck)[card]) <= clock.now + timedelta(minutes=30)


async def test_nothing_due_with_a_zero_new_limit_counts_every_card_as_new(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    size = len(_ids_in(session, deck, "Course::Networks"))

    reply = json.loads(await session.start_deck(deck, subdeck="Course::Networks", new_limit=0))

    assert (reply["status"], reply["cards"], reply["new_cards"], reply["next_due"]) == (
        "nothing_due", size, size, None,
    )


async def test_a_review_asks_and_counts_only_its_own_subdeck(tmp_path):
    session, clock = _session(tmp_path)
    deck = await _import(session, tmp_path)
    (security,) = _ids_in(session, deck, "Course::Security")
    (networks,) = [c for c in _ids_in(session, deck, "Course::Networks")
                   if c not in _ids_in(session, deck, "Course::Networks::DNS")]
    _seed(session, deck, security, "incorrect", T0)
    _seed(session, deck, networks, "incorrect", T0)
    clock.now = T0 + timedelta(hours=1)

    started = json.loads(await session.start_deck(deck, subdeck="Course::Networks", new_limit=0))
    asked = await _answer_all(session, "incorrect")
    finished = await _draw(session)

    assert (started["due"], started["new"]) == (1, 0)
    assert set(asked) == {networks}
    assert finished["due_tomorrow"] == 1  # the Security card is due too, but not in this subdeck


async def test_nothing_due_for_a_subdeck_ignores_an_earlier_due_date_elsewhere(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    (security,) = _ids_in(session, deck, "Course::Security")
    (networks,) = [c for c in _ids_in(session, deck, "Course::Networks")
                   if c not in _ids_in(session, deck, "Course::Networks::DNS")]
    elsewhere = _seed(session, deck, security, "incorrect", T0)
    here = _seed(session, deck, networks, "correct", T0)
    assert due_at(elsewhere) < due_at(here)

    reply = json.loads(await session.start_deck(deck, subdeck="Course::Networks", new_limit=0))

    assert reply["status"] == "nothing_due"
    assert datetime.fromisoformat(reply["next_due"]) == due_at(here)


async def test_due_tomorrow_counts_every_card_due_within_a_day_including_misses(tmp_path):
    session, _ = _session(tmp_path)
    deck = await _import(session, tmp_path)
    size = len(_ids_in(session, deck, "Course::Networks"))
    await session.start_deck(deck, subdeck="Course::Networks", new_limit=size)

    await _answer_all(session, "incorrect")
    finished = await _draw(session)

    assert finished["status"] == "finished" and finished["due_tomorrow"] == size
