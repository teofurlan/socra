"""Build Anki packages in the format a current Anki exports, for the deck tests.

The zip holds ``meta``, the ``collection.anki2`` placeholder, ``collection.anki21b`` (a
zstd-compressed SQLite file with Anki's schema 18 tables, ``COLLATE unicase`` included), the
zstd-compressed protobuf ``media`` list and one zstd-compressed member per media file.
"""
from __future__ import annotations

import dataclasses
import sqlite3
import zipfile
from pathlib import Path

from socra_server.adapters import zstd_codec

BASIC = 1001
REVERSED = 1002
CLOZE = 1003
IMAGE_OCCLUSION = 1004

_SCHEMA = """
CREATE TABLE col (id integer PRIMARY KEY, crt integer NOT NULL, mod integer NOT NULL, scm integer NOT NULL,
  ver integer NOT NULL, dty integer NOT NULL, usn integer NOT NULL, ls integer NOT NULL, conf text NOT NULL,
  models text NOT NULL, decks text NOT NULL, dconf text NOT NULL, tags text NOT NULL);
CREATE TABLE notes (id integer PRIMARY KEY, guid text NOT NULL, mid integer NOT NULL, mod integer NOT NULL,
  usn integer NOT NULL, tags text NOT NULL, flds text NOT NULL, sfld integer NOT NULL, csum integer NOT NULL,
  flags integer NOT NULL, data text NOT NULL);
CREATE TABLE cards (id integer PRIMARY KEY, nid integer NOT NULL, did integer NOT NULL, ord integer NOT NULL,
  mod integer NOT NULL, usn integer NOT NULL, type integer NOT NULL, queue integer NOT NULL, due integer NOT NULL,
  ivl integer NOT NULL, factor integer NOT NULL, reps integer NOT NULL, lapses integer NOT NULL,
  left integer NOT NULL, odue integer NOT NULL, odid integer NOT NULL, flags integer NOT NULL, data text NOT NULL);
CREATE TABLE fields (ntid integer NOT NULL, ord integer NOT NULL, name text NOT NULL COLLATE unicase,
  config blob NOT NULL, PRIMARY KEY (ntid, ord)) without rowid;
CREATE UNIQUE INDEX idx_fields_name_ntid ON fields (name, ntid);
CREATE TABLE templates (ntid integer NOT NULL, ord integer NOT NULL, name text NOT NULL COLLATE unicase,
  mtime_secs integer NOT NULL, usn integer NOT NULL, config blob NOT NULL, PRIMARY KEY (ntid, ord)) without rowid;
CREATE UNIQUE INDEX idx_templates_name_ntid ON templates (name, ntid);
CREATE TABLE notetypes (id integer NOT NULL PRIMARY KEY, name text NOT NULL COLLATE unicase,
  mtime_secs integer NOT NULL, usn integer NOT NULL, config blob NOT NULL);
CREATE UNIQUE INDEX idx_notetypes_name ON notetypes (name);
CREATE TABLE decks (id integer PRIMARY KEY NOT NULL, name text NOT NULL COLLATE unicase,
  mtime_secs integer NOT NULL, usn integer NOT NULL, common blob NOT NULL, kind blob NOT NULL);
CREATE UNIQUE INDEX idx_decks_name ON decks (name);
"""


def _unicase(a: str, b: str) -> int:
    a, b = a.casefold(), b.casefold()
    return (a > b) - (a < b)


def _varint(value: int) -> bytes:
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        out.append(byte | (0x80 if value else 0))
        if not value:
            return bytes(out)


def _field(number: int, value: int | bytes | str) -> bytes:
    if isinstance(value, int):
        return _varint(number << 3) + _varint(value)
    data = value.encode() if isinstance(value, str) else value
    return _varint(number << 3 | 2) + _varint(len(data)) + data


@dataclasses.dataclass
class Notetype:
    id: int
    name: str
    fields: list[str]
    templates: list[tuple[str, str]]
    cloze: bool = False


NOTETYPES = {
    BASIC: Notetype(BASIC, "Basic", ["Front", "Back"], [("{{Front}}", "{{FrontSide}}<hr id=answer>{{Back}}")]),
    REVERSED: Notetype(REVERSED, "Basic (and reversed card)", ["Front", "Back"], [
        ("{{Front}}", "{{FrontSide}}<hr id=answer>{{Back}}"),
        ("{{Back}}", "{{FrontSide}}<hr id=answer>{{Front}}"),
    ]),
    CLOZE: Notetype(CLOZE, "Cloze", ["Text", "Back Extra"], [
        ("{{cloze:Text}}", "{{cloze:Text}}<br>\n{{#Back Extra}}{{Back Extra}}{{/Back Extra}}"),
    ], cloze=True),
    IMAGE_OCCLUSION: Notetype(IMAGE_OCCLUSION, "Image Occlusion", ["Occlusion", "Image", "Header"], [
        ("{{#Header}}{{Header}}{{/Header}}{{cloze:Occlusion}}", "{{cloze:Occlusion}}"),
    ], cloze=True),
}


@dataclasses.dataclass
class Package:
    """What goes in the collection: deck paths use ``::`` like Anki shows them."""

    decks: dict[int, str] = dataclasses.field(default_factory=lambda: {1: "Default"})
    # (note id, notetype id, field values)
    notes: list[tuple[int, int, list[str]]] = dataclasses.field(default_factory=list)
    # (card id, note id, deck id, template ordinal, original deck id or 0)
    cards: list[tuple[int, int, int, int, int]] = dataclasses.field(default_factory=list)
    media: list[tuple[str, bytes]] = dataclasses.field(default_factory=list)
    notetypes: list[int] = dataclasses.field(default_factory=lambda: list(NOTETYPES))
    # Note types a test defines itself, stored beside the stock ones.
    custom: list[Notetype] = dataclasses.field(default_factory=list)

    def note(self, note_id: int, notetype: int, fields: list[str], deck: int, cards: int = 1) -> None:
        self.notes.append((note_id, notetype, fields))
        for ordinal in range(cards):
            self.cards.append((note_id * 10 + ordinal, note_id, deck, ordinal, 0))


def collection_bytes(package: Package, folder: Path) -> bytes:
    path = folder / "collection.sqlite"
    db = sqlite3.connect(path)
    db.create_collation("unicase", _unicase)
    db.executescript(_SCHEMA)
    db.execute("INSERT INTO col VALUES (1, 0, 0, 0, 18, 0, 0, 0, '', '', '', '', '')")
    for deck_id, name in package.decks.items():
        db.execute("INSERT INTO decks VALUES (?, ?, 0, 0, x'', x'')", (deck_id, name.replace("::", "\x1f")))
    for notetype in [NOTETYPES[ntid] for ntid in package.notetypes] + package.custom:
        ntid = notetype.id
        config = _field(1, 1) if notetype.cloze else b""
        db.execute("INSERT INTO notetypes VALUES (?, ?, 0, 0, ?)", (ntid, notetype.name, config))
        for ordinal, name in enumerate(notetype.fields):
            db.execute("INSERT INTO fields VALUES (?, ?, ?, x'')", (ntid, ordinal, name))
        for ordinal, (question, answer) in enumerate(notetype.templates):
            config = _field(1, question) + _field(2, answer)
            db.execute("INSERT INTO templates VALUES (?, ?, ?, 0, 0, ?)", (ntid, ordinal, f"Card {ordinal + 1}", config))
    for note_id, mid, fields in package.notes:
        db.execute(
            "INSERT INTO notes VALUES (?, ?, ?, 0, 0, '', ?, 0, 0, 0, '')",
            (note_id, f"guid{note_id}", mid, "\x1f".join(fields)),
        )
    for card_id, note_id, deck_id, ordinal, original in package.cards:
        db.execute(
            "INSERT INTO cards VALUES (?, ?, ?, ?, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, ?, 0, '')",
            (card_id, note_id, deck_id, ordinal, original),
        )
    db.commit()
    db.close()
    data = path.read_bytes()
    path.unlink()
    return data


def write_apkg(package: Package, path: Path, *, collection: bytes | None = None) -> Path:
    data = collection if collection is not None else collection_bytes(package, path.parent)
    media_list = b"".join(
        _field(1, _field(1, name) + _field(2, len(content)) + _field(3, b"\x00" * 20))
        for name, content in package.media
    )
    with zipfile.ZipFile(path, "w", zipfile.ZIP_STORED) as archive:
        archive.writestr("meta", _field(1, 3))
        archive.writestr("collection.anki2", b"placeholder: please update to the latest Anki version")
        archive.writestr("collection.anki21b", zstd_codec.compress(data))
        archive.writestr("media", zstd_codec.compress(media_list))
        for index, (_, content) in enumerate(package.media):
            archive.writestr(str(index), zstd_codec.compress(content))
    return path


def sample_package() -> Package:
    """Two subdecks of a course: three basic cards, one with images, and a cloze note."""
    package = Package(decks={1: "Default", 10: "Course", 11: "Course::Networks", 12: "Course::Networks::DNS",
                             13: "Course::Security"})
    package.media = [("diagram.png", b"\x89PNG fake"), ("answer.jpg", b"\xff\xd8 fake"), ("evil.svg", b"<svg/>")]
    package.note(1, BASIC, ["What does DNS resolve?", "Names to <b>IP&nbsp;addresses</b>"], 12)
    package.note(2, BASIC, ['Which layer is TCP? <img src="diagram.png">', 'Transport<br><img src="answer.jpg"><img src="evil.svg">'], 11)
    package.note(3, BASIC, ["What is a firewall?", "<ul><li>A filter</li><li>Between networks</li></ul>"], 13)
    package.note(4, CLOZE, ["{{c1::Port 53}} serves {{c2::DNS::protocol}}", "Both UDP and TCP"], 12, cards=2)
    return package
