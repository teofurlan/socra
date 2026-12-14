import json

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


def test_parent_dir_is_created(tmp_path):
    path = tmp_path / "deck" / "nested" / "reviews.json"
    ReviewFile(path).update("c1", SCHEDULE)
    assert path.exists()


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
