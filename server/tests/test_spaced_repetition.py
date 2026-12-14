from datetime import datetime, timedelta, timezone

from socra_server.domain.spaced_repetition import StudyQueue, count_due_by, study_queue

NOW = datetime(2026, 1, 10, 9, 0, tzinfo=timezone.utc)


def _due_of(offsets: dict[str, timedelta]):
    """``due_of`` for cards due at NOW plus an offset; a card not listed is new."""
    return lambda card_id: NOW + offsets[card_id] if card_id in offsets else None


def test_study_queue_orders_due_oldest_first_and_limits_new():
    due_of = _due_of({
        "a": timedelta(hours=-1), "b": timedelta(days=-2), "c": timedelta(days=3), "d": timedelta(hours=-1),
    })

    queue = study_queue(["a", "b", "c", "d", "n1", "n2", "n3"], due_of, NOW, new_limit=2)

    assert queue == StudyQueue(due=("b", "a", "d"), new=("n1", "n2"))


def test_study_queue_card_due_exactly_now_is_due():
    assert study_queue(["a"], _due_of({"a": timedelta(0)}), NOW, new_limit=5).due == ("a",)


def test_study_queue_ignores_unknown_ids_and_zero_new_limit():
    queue = study_queue(["a"], _due_of({"gone": timedelta(days=-1)}), NOW, new_limit=0)

    assert queue == StudyQueue(due=(), new=())


def test_study_queue_never_takes_a_negative_new_limit():
    assert study_queue(["a", "b"], _due_of({}), NOW, new_limit=-3).new == ()


def test_count_due_by_counts_scheduled_cards_only():
    due_of = _due_of({"a": timedelta(hours=-1), "b": timedelta(hours=10), "c": timedelta(days=3)})
    ids = ["a", "b", "c", "new"]

    assert count_due_by(ids, due_of, NOW + timedelta(days=1)) == 2
    assert count_due_by(ids, due_of, NOW + timedelta(days=5)) == 3
