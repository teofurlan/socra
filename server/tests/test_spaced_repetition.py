import json
from datetime import datetime, timedelta, timezone

import pytest
from fsrs import Scheduler

from socra_server.domain.spaced_repetition import SpacedRepetition, StudyQueue

NOW = datetime(2026, 1, 10, 9, 0, tzinfo=timezone.utc)


def make() -> SpacedRepetition:
    return SpacedRepetition(Scheduler(enable_fuzzing=False))


def test_correct_is_due_later_than_partial():
    sr = make()
    correct = sr.review(None, "correct", NOW)
    partial = sr.review(None, "partial", NOW)
    assert sr.due_at(correct) > sr.due_at(partial)


def test_incorrect_is_due_within_minutes():
    sr = make()
    due = sr.due_at(sr.review(None, "incorrect", NOW))
    assert NOW < due <= NOW + timedelta(minutes=30)


def test_incorrect_on_a_mature_card_comes_back_within_the_session():
    sr = make()
    schedule = None
    now = NOW
    for _ in range(4):
        schedule = sr.review(schedule, "correct", now)
        now = sr.due_at(schedule)
    lapsed = sr.review(schedule, "incorrect", now)
    assert sr.due_at(lapsed) - now <= timedelta(minutes=30)


def test_intervals_grow_on_successive_correct_answers():
    sr = make()
    schedule = None
    now = NOW
    intervals = []
    for _ in range(5):
        schedule = sr.review(schedule, "correct", now)
        due = sr.due_at(schedule)
        intervals.append(due - now)
        now = due
    assert intervals == sorted(intervals)
    assert intervals[-1] > intervals[2] > timedelta(days=1)


def test_review_round_trips_through_json():
    sr = make()
    first = sr.review(None, "correct", NOW)
    restored = json.loads(json.dumps(first))
    assert restored == first
    second = sr.review(restored, "correct", sr.due_at(restored))
    assert json.loads(json.dumps(second)) == second
    assert sr.due_at(second) > sr.due_at(restored)


def test_unknown_verdict_raises():
    with pytest.raises(ValueError):
        make().review(None, "maybe", NOW)  # type: ignore[arg-type]


def _due_in(sr: SpacedRepetition, delta: timedelta) -> dict:
    """A schedule whose next review falls ``delta`` from NOW."""
    schedule = sr.review(None, "correct", NOW - timedelta(days=30))
    schedule["due"] = (NOW + delta).isoformat()
    return schedule


def test_study_queue_orders_due_oldest_first_and_limits_new():
    sr = make()
    schedules = {
        "a": _due_in(sr, timedelta(hours=-1)),
        "b": _due_in(sr, timedelta(days=-2)),
        "c": _due_in(sr, timedelta(days=3)),
        "d": _due_in(sr, timedelta(hours=-1)),
    }
    queue = sr.study_queue(["a", "b", "c", "d", "n1", "n2", "n3"], schedules, NOW, new_limit=2)
    assert queue == StudyQueue(due=("b", "a", "d"), new=("n1", "n2"))


def test_study_queue_card_due_exactly_now_is_due():
    sr = make()
    queue = sr.study_queue(["a"], {"a": _due_in(sr, timedelta(0))}, NOW, new_limit=5)
    assert queue.due == ("a",)


def test_study_queue_ignores_unknown_ids_and_zero_new_limit():
    sr = make()
    schedules = {"gone": _due_in(sr, timedelta(days=-1))}
    queue = sr.study_queue(["a"], schedules, NOW, new_limit=0)
    assert queue == StudyQueue(due=(), new=())


@pytest.mark.parametrize("malformed", [{"nonsense": 1}, "text", {"due": "yesterday"}])
def test_review_treats_malformed_schedule_as_a_new_card(malformed):
    sr = make()
    assert sr.review(malformed, "correct", NOW) == sr.review(None, "correct", NOW)


def test_study_queue_treats_malformed_schedule_as_new():
    sr = make()
    schedules = {"a": {"nonsense": 1}, "b": "text", "c": {**_due_in(sr, timedelta(days=-1)), "due": "yesterday"}}
    queue = sr.study_queue(["a", "b", "c"], schedules, NOW, new_limit=10)
    assert queue == StudyQueue(due=(), new=("a", "b", "c"))


def test_summary_counts_cards_due_by_a_time():
    sr = make()
    schedules = {
        "a": _due_in(sr, timedelta(hours=-1)),
        "b": _due_in(sr, timedelta(hours=10)),
        "c": _due_in(sr, timedelta(days=3)),
    }
    ids = ["a", "b", "c", "new"]
    assert sr.count_due_by(ids, schedules, NOW + timedelta(days=1)) == 2
    assert sr.count_due_by(ids, schedules, NOW + timedelta(days=5)) == 3


def _naive_schedule() -> dict:
    """A well-formed schedule whose ``due`` lost its UTC offset."""
    schedule = make().review(None, "correct", NOW)
    schedule["due"] = schedule["due"].replace("+00:00", "")
    assert "+" not in schedule["due"]
    return schedule


NAIVE = _naive_schedule()


def test_a_naive_due_datetime_is_a_malformed_schedule():
    with pytest.raises(ValueError):
        make().due_at(NAIVE)


def test_a_naive_due_counts_as_new_in_the_queue_and_the_due_count():
    sr = make()
    schedules = {"a": NAIVE}

    queue = sr.study_queue(["a"], schedules, NOW, 5)

    assert queue == StudyQueue(due=(), new=("a",))
    assert sr.count_due_by(["a"], schedules, NOW + timedelta(days=30)) == 0


def test_reviewing_a_naive_due_schedule_starts_the_card_over_as_new():
    sr = make()

    assert sr.review(NAIVE, "correct", NOW) == sr.review(None, "correct", NOW)
