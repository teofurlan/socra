"""Reading Anki packages in the format a current Anki exports (zstd SQLite, protobuf media)."""
from __future__ import annotations

import zipfile

import pytest

from socra_server.adapters import zstd_codec
from socra_server.adapters.anki_package import AnkiPackageError, read_apkg
from tests.apkg_builder import (
    BASIC, CLOZE, IMAGE_OCCLUSION, REVERSED, Notetype, Package, collection_bytes, sample_package, write_apkg,
)


def _by_question(contents):
    return {card.question: card for card in contents.cards}


def test_basic_cards_become_plain_text_with_their_deck_path(tmp_path):
    contents = read_apkg(write_apkg(sample_package(), tmp_path / "course.apkg"))

    card = _by_question(contents)["What does DNS resolve?"]
    assert card.answer == "Names to IP addresses"
    assert card.deck == "Course::Networks::DNS"
    assert card.id == "10"


def test_lists_and_line_breaks_survive_as_lines(tmp_path):
    contents = read_apkg(write_apkg(sample_package(), tmp_path / "course.apkg"))

    assert _by_question(contents)["What is a firewall?"].answer == "- A filter\n- Between networks"


def test_images_are_renamed_by_media_index_and_extracted_but_never_svg(tmp_path):
    contents = read_apkg(write_apkg(sample_package(), tmp_path / "course.apkg"))

    card = _by_question(contents)["Which layer is TCP?"]
    assert card.question_images == ("m0.png",)
    assert card.answer_images == ("m1.jpg",)
    assert card.answer == "Transport"
    assert contents.media == {"m0.png": b"\x89PNG fake", "m1.jpg": b"\xff\xd8 fake"}


def test_a_cloze_note_gives_one_card_per_cloze_with_the_hint(tmp_path):
    contents = read_apkg(write_apkg(sample_package(), tmp_path / "course.apkg"))

    cards = _by_question(contents)
    first = cards["[...] serves DNS"]
    second = cards["Port 53 serves [protocol]"]
    assert first.answer == "Port 53\nBoth UDP and TCP"
    assert second.answer == "DNS\nBoth UDP and TCP"


def test_a_reversed_note_asks_each_side(tmp_path):
    package = Package(decks={1: "Default"})
    package.note(1, REVERSED, ["perro", "dog"], 1, cards=2)

    contents = read_apkg(write_apkg(package, tmp_path / "words.apkg"))

    assert {(c.question, c.answer) for c in contents.cards} == {("perro", "dog"), ("dog", "perro")}


def test_image_occlusion_and_empty_cards_are_skipped_and_counted(tmp_path):
    package = Package(decks={1: "Default"})
    package.note(1, IMAGE_OCCLUSION, ["{{c1::image-occlusion:rect:left=.1:top=.2}}", '<img src="a.png">', ""], 1)
    package.note(2, BASIC, ["", "only an answer"], 1)
    package.note(3, BASIC, ["Kept?", "Yes"], 1)

    contents = read_apkg(write_apkg(package, tmp_path / "mixed.apkg"))

    assert [c.question for c in contents.cards] == ["Kept?"]
    assert contents.skipped == 2


def test_a_card_in_a_filtered_deck_keeps_its_original_deck(tmp_path):
    package = Package(decks={1: "Default", 2: "Biology", 3: "Filtered"})
    package.notes.append((1, BASIC, ["Cell?", "Unit of life"]))
    package.cards.append((10, 1, 3, 0, 2))

    contents = read_apkg(write_apkg(package, tmp_path / "bio.apkg"))

    assert contents.cards[0].deck == "Biology"


def test_a_note_whose_note_type_is_missing_asks_its_first_field(tmp_path):
    package = Package(decks={1: "Default"}, notetypes=[])
    package.note(1, BASIC, ["Front text", "Back text"], 1)
    package.note(2, CLOZE, ["{{c1::Paris}} is in France", "Capital"], 1)

    contents = read_apkg(write_apkg(package, tmp_path / "orphans.apkg"))

    assert {(c.question, c.answer) for c in contents.cards} == {
        ("Front text", "Back text"), ("[...] is in France", "Paris\nCapital"),
    }


def test_a_legacy_package_is_refused_with_a_way_out(tmp_path):
    path = tmp_path / "old.apkg"
    with zipfile.ZipFile(path, "w") as archive:
        archive.writestr("collection.anki2", b"SQLite format 3\x00")
        archive.writestr("media", b"{}")

    with pytest.raises(AnkiPackageError, match="legacy"):
        read_apkg(path)


def test_a_file_that_is_not_a_zip_is_refused(tmp_path):
    path = tmp_path / "notes.apkg"
    path.write_bytes(b"not a zip")

    with pytest.raises(AnkiPackageError, match="not a zip"):
        read_apkg(path)


def test_a_collection_that_is_not_zstd_is_refused(tmp_path):
    path = tmp_path / "broken.apkg"
    with zipfile.ZipFile(path, "w") as archive:
        archive.writestr("collection.anki21b", b"plain bytes, not zstd")

    with pytest.raises(AnkiPackageError, match="decompressed"):
        read_apkg(path)


def test_a_collection_that_is_not_sqlite_is_refused(tmp_path):
    path = write_apkg(Package(), tmp_path / "garbage.apkg", collection=b"not a database" * 100)

    with pytest.raises(AnkiPackageError, match="could not be read"):
        read_apkg(path)


def test_zstd_data_that_expands_past_the_limit_is_refused():
    packed = zstd_codec.compress(b"\x00" * 10_000)

    assert zstd_codec.decompress(packed, 10_000) == b"\x00" * 10_000
    with pytest.raises(zstd_codec.ZstdError, match="expands"):
        zstd_codec.decompress(packed, 9_999)


def test_truncated_zstd_data_is_refused_instead_of_read_short():
    packed = zstd_codec.compress(bytes(range(256)) * 64)

    with pytest.raises(zstd_codec.ZstdError, match="truncated"):
        zstd_codec.decompress(packed[:-3], 1_000_000)


# --- Review findings (#154): each pins a hostile or unusual input -------------------------------

def _one_type(tmp_path, notetype, fields, cards=1, name="custom.apkg"):
    package = Package(decks={1: "Default"}, notetypes=[], custom=[notetype])
    package.note(1, notetype.id, fields, 1, cards=cards)
    return read_apkg(write_apkg(package, tmp_path / name))


def test_a_hint_field_is_not_spoken_with_the_question(tmp_path):
    notetype = Notetype(2001, "Hinted", ["Front", "Back"], [("{{Front}}<br>{{hint:Back}}", "{{Back}}")])

    card = _one_type(tmp_path, notetype, ["Capital of France?", "Paris"]).cards[0]

    assert card.question == "Capital of France?"
    assert card.answer == "Paris"


def test_a_nested_cloze_note_is_skipped_instead_of_asking_broken_markup(tmp_path):
    package = Package(decks={1: "Default"})
    package.note(1, CLOZE, ["{{c1::foo {{c2::bar}} baz}} end", ""], 1, cards=2)
    package.note(2, BASIC, ["Kept?", "Yes"], 1)

    contents = read_apkg(write_apkg(package, tmp_path / "nested.apkg"))

    assert [c.question for c in contents.cards] == ["Kept?"]
    assert contents.skipped == 2


def test_a_cloze_card_past_the_first_uses_the_template_whatever_the_field_order(tmp_path):
    notetype = Notetype(2002, "Cloze extra first", ["Extra", "Text"],
                        [("{{cloze:Text}}", "{{cloze:Text}}<br>{{Extra}}")], cloze=True)

    contents = _one_type(tmp_path, notetype, ["Note", "{{c1::Paris}} is in {{c2::France}}"], cards=2)

    assert {(c.question, c.answer) for c in contents.cards} == {
        ("[...] is in France", "Paris\nNote"), ("Paris is in [...]", "France\nNote"),
    }


def test_table_cells_and_superscripts_keep_their_boundaries(tmp_path):
    package = Package(decks={1: "Default"})
    package.note(1, BASIC, ["Values?", "<table><tr><td>1</td><td>2</td></tr><tr><td>a</td><td>b</td></tr></table>x<sup>2</sup>"], 1)

    card = read_apkg(write_apkg(package, tmp_path / "table.apkg")).cards[0]

    assert card.answer == "1 | 2\na | b\nx^2"


def test_a_percent_encoded_image_source_finds_its_media(tmp_path):
    package = Package(decks={1: "Default"})
    package.media = [("my pic.png", b"png")]
    package.note(1, BASIC, ['Which? <img src="my%20pic.png">', "That one"], 1)

    contents = read_apkg(write_apkg(package, tmp_path / "encoded.apkg"))

    assert contents.cards[0].question_images == ("m0.png",)
    assert contents.media == {"m0.png": b"png"}


def test_a_card_with_an_empty_answer_is_skipped(tmp_path):
    package = Package(decks={1: "Default"})
    package.note(1, BASIC, ["Question with no answer?", "<br>"], 1)
    package.note(2, BASIC, ["Kept?", "Yes"], 1)

    contents = read_apkg(write_apkg(package, tmp_path / "empty.apkg"))

    assert [c.question for c in contents.cards] == ["Kept?"]
    assert contents.skipped == 1


def test_a_cloze_number_too_long_to_parse_skips_only_that_note(tmp_path):
    package = Package(decks={1: "Default"})
    package.note(1, CLOZE, ["{{c" + "9" * 5000 + "::x}} y", ""], 1)
    package.note(2, BASIC, ["Kept?", "Yes"], 1)

    contents = read_apkg(write_apkg(package, tmp_path / "digits.apkg"))

    assert [c.question for c in contents.cards] == ["Kept?"]


def test_an_oversized_field_skips_its_note(tmp_path):
    package = Package(decks={1: "Default"})
    package.note(1, BASIC, ["x" * 200_001, "y"], 1)
    package.note(2, BASIC, ["Kept?", "Yes"], 1)

    contents = read_apkg(write_apkg(package, tmp_path / "huge.apkg"))

    assert [c.question for c in contents.cards] == ["Kept?"]
    assert contents.skipped == 1


def test_a_collection_whose_queries_never_end_is_stopped(tmp_path, monkeypatch):
    import sqlite3
    import types

    from socra_server.adapters import anki_package

    folder = tmp_path / "build"
    folder.mkdir()
    package = Package()
    package.note(0, BASIC, ["Q", "A"], 1)
    data = collection_bytes(package, folder)
    db_path = folder / "loop.sqlite"
    db_path.write_bytes(data)
    db = sqlite3.connect(db_path)
    db.execute("DROP TABLE cards")
    db.execute(
        "CREATE VIEW cards AS WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n) "
        "SELECT x AS id, 0 AS nid, 1 AS did, 0 AS ord, 0 AS odid FROM n WHERE x < 0"
    )
    db.commit()
    db.close()

    # A fake clock that moves a quarter second on every reading: the deadline passes after a few
    # progress-handler calls whatever the speed of the machine.
    ticks = iter(range(1, 10_000_000))
    monkeypatch.setattr(anki_package, "time", types.SimpleNamespace(monotonic=lambda: next(ticks) * 0.25))
    monkeypatch.setattr(anki_package, "QUERY_SECONDS", 0.5)

    with pytest.raises(AnkiPackageError, match="too long"):
        read_apkg(write_apkg(Package(), tmp_path / "loop.apkg", collection=db_path.read_bytes()))


def test_a_temp_file_that_cannot_be_removed_does_not_lose_the_import(tmp_path, monkeypatch):
    from socra_server.adapters import anki_package

    def locked(_path):
        raise PermissionError("in use")

    path = write_apkg(sample_package(), tmp_path / "course.apkg")
    monkeypatch.setattr(anki_package.os, "unlink", locked)

    assert len(read_apkg(path).cards) == 5


# --- Review findings (#154), second round ---------------------------------------------------------

def _timed(action, limit=1.0):
    import time

    start = time.perf_counter()
    result = action()
    assert time.perf_counter() - start < limit
    return result


def test_unterminated_cloze_markers_are_parsed_in_linear_time(tmp_path):
    package = Package(decks={1: "Default"})
    package.note(1, CLOZE, ["{{c1::" * 2000, ""], 1)
    package.note(2, BASIC, ["Kept?", "Yes"], 1)

    contents = _timed(lambda: read_apkg(write_apkg(package, tmp_path / "cloze.apkg")))

    assert [c.question for c in contents.cards] == ["Kept?"]


def test_an_unterminated_section_repeated_many_times_is_parsed_in_linear_time(tmp_path):
    notetype = Notetype(2010, "Open", ["Front", "Back"], [("{{#A}}" * 8000 + "{{Front}}", "{{Back}}")])

    contents = _timed(lambda: _one_type(tmp_path, notetype, ["Q", "A"]))

    assert contents.cards == () and contents.skipped == 1


def test_an_unterminated_replacement_repeated_many_times_is_parsed_in_linear_time(tmp_path):
    notetype = Notetype(2011, "Open tags", ["Front", "Back"], [("{{a" * 16000, "{{Back}}")])

    contents = _timed(lambda: _one_type(tmp_path, notetype, ["Q", "A"]))

    assert contents.cards == () and contents.skipped == 1


def test_a_template_is_parsed_once_however_many_cards_use_it(tmp_path, monkeypatch):
    from socra_server.adapters import anki_package

    calls = []
    real = anki_package._parse_template
    monkeypatch.setattr(anki_package, "_parse_template", lambda text: calls.append(text) or real(text))
    notetype = Notetype(2012, "Many", ["Front", "Back"], [("{{Front}}", "{{Back}}")])
    package = Package(decks={1: "Default"}, notetypes=[], custom=[notetype])
    for number in range(1, 201):
        package.note(number, notetype.id, [f"Q{number}", f"A{number}"], 1)

    contents = read_apkg(write_apkg(package, tmp_path / "many.apkg"))

    assert len(contents.cards) == 200
    assert len(calls) == 2


def test_a_template_repeating_a_huge_field_skips_the_card_before_building_it(tmp_path):
    notetype = Notetype(2013, "Blowup", ["Front", "Back"], [("{{Front}}" * 5000, "{{Back}}")])
    package = Package(decks={1: "Default"}, notetypes=[], custom=[notetype])
    package.note(1, notetype.id, ["x" * 200_000, "A"], 1)
    package.note(2, notetype.id, ["Small", "A"], 1)

    contents = _timed(lambda: read_apkg(write_apkg(package, tmp_path / "blowup.apkg")), limit=2.0)

    assert [c.answer for c in contents.cards] == ["A"] and contents.skipped == 1


def test_an_import_whose_cards_hold_too_much_text_is_refused(tmp_path, monkeypatch):
    from socra_server.adapters import anki_package

    monkeypatch.setattr(anki_package, "MAX_TOTAL_TEXT_CHARS", 1_000)
    package = Package(decks={1: "Default"})
    for number in range(1, 30):
        package.note(number, BASIC, [f"Question {number} " + "q" * 50, "a" * 50], 1)

    with pytest.raises(AnkiPackageError, match="more text"):
        read_apkg(write_apkg(package, tmp_path / "wordy.apkg"))


def test_a_deck_of_a_real_size_still_imports_in_full(tmp_path):
    package = Package(decks={1: "Default"})
    for number in range(1, 601):
        package.note(number, BASIC, [f"Question {number}? " + "q" * 300, "<b>a</b> " * 100], 1)

    assert len(read_apkg(write_apkg(package, tmp_path / "big.apkg")).cards) == 600


def test_a_type_answer_field_shows_its_value_on_the_answer_side_only(tmp_path):
    notetype = Notetype(2020, "Typed", ["Front", "Back"],
                        [("{{Front}}<br>{{type:Back}}", "{{Front}}<hr id=answer>{{type:Back}}")])

    card = _one_type(tmp_path, notetype, ["Capital?", "Paris"]).cards[0]

    assert card.question == "Capital?"
    assert "Paris" in card.answer


def test_a_hint_field_stays_hidden_on_the_answer_side_too(tmp_path):
    notetype = Notetype(2021, "Hinted answer", ["Front", "Back"], [("{{Front}}", "{{Back}}{{hint:Front}}")])

    assert _one_type(tmp_path, notetype, ["Capital?", "Paris"]).cards[0].answer == "Paris"


def test_an_answer_that_is_only_an_image_dropped_by_the_import_is_skipped(tmp_path):
    package = Package(decks={1: "Default"})
    package.media = [("evil.svg", b"<svg/>")]
    package.note(1, BASIC, ["An svg?", '<img src="evil.svg">'], 1)
    package.note(2, BASIC, ["A missing file?", '<img src="gone.png">'], 1)
    package.note(3, BASIC, ["Kept?", "Yes"], 1)

    contents = read_apkg(write_apkg(package, tmp_path / "dropped.apkg"))

    assert [c.question for c in contents.cards] == ["Kept?"]
    assert contents.skipped == 2


def test_an_answer_whose_only_image_fails_to_decompress_is_skipped(tmp_path):
    package = Package(decks={1: "Default"})
    package.media = [("a.png", b"png")]
    package.note(1, BASIC, ["Broken picture?", '<img src="a.png">'], 1)
    package.note(2, BASIC, ["Kept?", "Yes"], 1)
    path = write_apkg(package, tmp_path / "corrupt.apkg")
    with zipfile.ZipFile(path) as archive:
        members = {name: archive.read(name) for name in archive.namelist()}
    members["0"] = b"\x28\xb5\x2f\xfd" + b"not really zstd"
    with zipfile.ZipFile(path, "w") as archive:
        for name, data in members.items():
            archive.writestr(name, data)

    contents = read_apkg(path)

    assert [c.question for c in contents.cards] == ["Kept?"]
    assert contents.skipped == 1


def test_an_image_the_import_could_not_recover_is_counted_on_its_card(tmp_path):
    package = Package(decks={1: "Default"})
    package.media = [("evil.svg", b"<svg/>"), ("ok.png", b"png")]
    package.note(1, BASIC, ['Which? <img src="gone.png"> <img src="ok.png">', 'Text <img src="evil.svg">'], 1)
    package.note(2, BASIC, ["Plain?", "Yes"], 1)

    cards = _by_question(read_apkg(write_apkg(package, tmp_path / "lost.apkg")))

    lost = cards["Which?"]
    assert (lost.question_missing_images, lost.answer_missing_images) == (1, 1)
    assert lost.question_images == ("m1.png",)
    plain = cards["Plain?"]
    assert (plain.question_missing_images, plain.answer_missing_images) == (0, 0)
