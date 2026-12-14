import json
import threading

import pytest

from socra_server.adapters import review_file
from socra_server.adapters.review_file import ReviewFile

SCHEDULE = {"card_id": 0, "state": 2, "due": "2026-01-10T09:00:00+00:00"}


def test_missing_file_reads_empty(tmp_path):
    assert ReviewFile(tmp_path / "reviews.json").read() == {}


def test_update_round_trips(tmp_path):
    rf = ReviewFile(tmp_path / "reviews.json")
    assert rf.update("c1", SCHEDULE) == {"c1": SCHEDULE}
    rf.update("c2", {"x": 1})
    assert ReviewFile(tmp_path / "reviews.json").read() == {"c1": SCHEDULE, "c2": {"x": 1}}


def test_update_replaces_an_existing_card(tmp_path):
    rf = ReviewFile(tmp_path / "reviews.json")
    rf.update("c1", SCHEDULE)
    rf.update("c1", {"x": 2})
    assert rf.read() == {"c1": {"x": 2}}


@pytest.mark.parametrize("text", ["{not json", "[1, 2]", '"text"', ""])
def test_corrupt_or_wrong_shape_reads_empty(tmp_path, text):
    path = tmp_path / "reviews.json"
    path.write_text(text, encoding="utf-8")
    assert ReviewFile(path).read() == {}


def test_non_dict_entries_are_dropped(tmp_path):
    path = tmp_path / "reviews.json"
    path.write_text(json.dumps({"ok": SCHEDULE, "bad": "x", "worse": [1], "nul": None}), encoding="utf-8")
    assert ReviewFile(path).read() == {"ok": SCHEDULE}


def test_failed_write_leaves_the_old_file_intact(tmp_path, monkeypatch):
    path = tmp_path / "reviews.json"
    rf = ReviewFile(path)
    rf.update("c1", SCHEDULE)
    before = path.read_text(encoding="utf-8")

    def boom(*args, **kwargs):
        raise PermissionError("denied")

    monkeypatch.setattr(review_file.os, "replace", boom)
    monkeypatch.setattr("socra_server.adapters.preferences_file.RETRY_DELAYS_S", ())
    with pytest.raises(PermissionError):
        rf.update("c2", {"x": 1})
    assert path.read_text(encoding="utf-8") == before
    assert [p.name for p in tmp_path.iterdir()] == ["reviews.json"]


def test_unreadable_existing_file_raises(tmp_path, monkeypatch):
    path = tmp_path / "reviews.json"
    path.write_text("{}", encoding="utf-8")
    monkeypatch.setattr("socra_server.adapters.preferences_file.RETRY_DELAYS_S", ())
    monkeypatch.setattr(type(path), "read_text", lambda self, **kw: (_ for _ in ()).throw(PermissionError("x")))
    with pytest.raises(OSError):
        ReviewFile(path).read()


def test_update_does_not_create_a_missing_folder(tmp_path):
    path = tmp_path / "deck" / "reviews.json"

    with pytest.raises(OSError):
        ReviewFile(path).update("c1", SCHEDULE)

    assert list(tmp_path.iterdir()) == []


def test_instances_on_one_path_share_a_lock(tmp_path):
    path = tmp_path / "reviews.json"

    assert review_file.lock_for(path) is review_file.lock_for(tmp_path / "x" / ".." / "reviews.json")
    assert review_file.lock_for(path) is not review_file.lock_for(tmp_path / "other.json")


def test_two_instances_on_one_path_do_not_lose_an_update(tmp_path, monkeypatch):
    path = tmp_path / "reviews.json"
    first, second = ReviewFile(path), ReviewFile(path)
    first_loading, release_first, second_reached_lock = threading.Event(), threading.Event(), threading.Event()
    second_loading = threading.Event()
    real_load = ReviewFile._load

    def load(self):
        # The start of the critical section of ``update``: who is inside it right now.
        (first_loading if self is first else second_loading).set()
        if self is first:
            assert release_first.wait(timeout=10), "the first writer was never released"
        return real_load(self)

    class Signal:
        def __init__(self, lock):
            self._lock = lock

        def __enter__(self):
            second_reached_lock.set()
            return self._lock.__enter__()

        def __exit__(self, *exc):
            return self._lock.__exit__(*exc)

    monkeypatch.setattr(ReviewFile, "_load", load)
    second._lock = Signal(second._lock)
    threads = [
        threading.Thread(target=first.update, args=("a", {"x": 1})),
        threading.Thread(target=second.update, args=("b", {"x": 2})),
    ]
    threads[0].start()
    assert first_loading.wait(timeout=10)
    threads[1].start()
    assert second_reached_lock.wait(timeout=10)

    # The second writer has asked for the lock the first one holds: it must not get inside.
    # (A negative check, so it needs a short wait; a working lock never lets the event be set.)
    assert not second_loading.wait(timeout=0.2)
    release_first.set()
    for thread in threads:
        thread.join(timeout=10)

    assert second_loading.is_set()
    assert real_load(ReviewFile(path))[0] == {"a": {"x": 1}, "b": {"x": 2}}


@pytest.mark.parametrize("text", ["{not json", "[1, 2]"])
def test_update_keeps_a_corrupt_file_aside_before_writing(tmp_path, text):
    path = tmp_path / "reviews.json"
    path.write_bytes(text.encode("utf-8"))

    ReviewFile(path).update("c1", SCHEDULE)

    (kept,) = [p for p in tmp_path.iterdir() if p.name.startswith("reviews.json.corrupt-")]
    assert kept.read_bytes() == text.encode("utf-8")
    assert ReviewFile(path).read() == {"c1": SCHEDULE}


def test_read_does_not_move_a_corrupt_file(tmp_path):
    path = tmp_path / "reviews.json"
    path.write_text("{not json", encoding="utf-8")

    assert ReviewFile(path).read() == {}

    assert [p.name for p in tmp_path.iterdir()] == ["reviews.json"]


def test_update_leaves_a_valid_file_in_place(tmp_path):
    path = tmp_path / "reviews.json"
    rf = ReviewFile(path)
    rf.update("c1", SCHEDULE)
    rf.update("c2", SCHEDULE)

    assert [p.name for p in tmp_path.iterdir()] == ["reviews.json"]


def test_read_waits_for_the_lock_held_by_a_folder_swap(tmp_path):
    path = tmp_path / "reviews.json"
    ReviewFile(path).update("c1", SCHEDULE)
    holding, release, started = threading.Event(), threading.Event(), threading.Event()
    result: list = []

    def swap():
        with review_file.lock_for(path):
            path.unlink()  # the gap of DeckStore.save: no file, no folder
            holding.set()
            assert release.wait(timeout=10)
            path.write_text(json.dumps({"c1": SCHEDULE}), encoding="utf-8")

    def read():
        started.set()
        result.append(ReviewFile(path).read())

    swapper = threading.Thread(target=swap)
    swapper.start()
    assert holding.wait(timeout=10)
    reader = threading.Thread(target=read)
    reader.start()
    assert started.wait(timeout=10)
    reader.join(timeout=0.2)
    assert reader.is_alive(), "the read did not wait for the lock"
    assert result == []

    release.set()
    swapper.join(timeout=10)
    reader.join(timeout=10)

    assert result == [{"c1": SCHEDULE}]


def test_invalid_utf8_reads_empty_and_update_keeps_it_aside(tmp_path):
    path = tmp_path / "reviews.json"
    path.write_bytes(b"\xff\xfe")

    assert ReviewFile(path).read() == {}

    ReviewFile(path).update("c1", SCHEDULE)

    (kept,) = [p for p in tmp_path.iterdir() if p.name.startswith("reviews.json.corrupt-")]
    assert kept.read_bytes() == b"\xff\xfe"
    assert ReviewFile(path).read() == {"c1": SCHEDULE}
