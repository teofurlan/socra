"""Read an Anki package (.apkg) exported by a current Anki into plain-text cards.

An ``.apkg`` is a zip. ``collection.anki2`` in it is only a placeholder asking to update
Anki; the data is ``collection.anki21b``, a zstd-compressed SQLite file (schema 18). In it
``notes.flds`` separates fields with ``\\x1f``, ``decks.name`` separates levels the same way,
and each card links a note to a deck and a template (``ord``). The ``media`` member is a
zstd-compressed protobuf list whose entry *i* names zip member ``str(i)``, itself zstd data.

The package is untrusted: every member is read with a size cap, the SQLite copy is opened
read-only, card HTML is reduced to text and never rendered, and media file names are never
used as paths (images are renamed ``m<index>.<ext>``).
"""
from __future__ import annotations

import dataclasses
import logging
import os
import re
import sqlite3
import tempfile
import time
import zipfile
from collections.abc import Iterator
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote

from socra_server.adapters import zstd_codec
from socra_server.domain.decks import SEPARATOR, Card

logger = logging.getLogger(__name__)

COLLECTION = "collection.anki21b"
LEGACY_COLLECTIONS = ("collection.anki21", "collection.anki2")
MEDIA = "media"
MAX_COLLECTION_BYTES = 256 * 1024 * 1024
MAX_MEDIA_MAP_BYTES = 16 * 1024 * 1024
MAX_IMAGE_BYTES = 20 * 1024 * 1024
MAX_MEDIA_TOTAL_BYTES = 256 * 1024 * 1024
MAX_CARDS = 50_000
# A field or template longer than this is not a study card; its note is skipped, which also keeps
# the template and cloze patterns away from inputs long enough to make them slow.
MAX_FIELD_CHARS = 200_000
MAX_TEMPLATE_CHARS = 50_000
# Reading the collection stops after this long: a hostile file can define endless queries.
QUERY_SECONDS = 30.0
# Images a scene may show; never SVG (it can carry script) or anything else.
IMAGE_EXTENSIONS = frozenset({"png", "jpg", "jpeg", "gif", "webp", "bmp"})

FIELD_SEPARATOR = "\x1f"
_CLOZE = re.compile(r"\{\{c(\d{1,4})::(.*?)(?:::(.*?))?\}\}", re.DOTALL)
_SECTION = re.compile(r"\{\{([#^])\s*([^}]+?)\s*\}\}(.*?)\{\{/\s*\2\s*\}\}", re.DOTALL)
_REPLACEMENT = re.compile(r"\{\{([^#^/][^}]*?)\}\}")
_SOUND = re.compile(r"\[sound:[^\]]*\]")
_KIND_CLOZE = 1


class AnkiPackageError(ValueError):
    """The file is not an Anki package this reader understands; the message says why."""


@dataclasses.dataclass(frozen=True)
class PackageContents:
    cards: tuple[Card, ...]
    # Notes that give no spoken question (image occlusion, a card that renders empty).
    skipped: int
    # Renamed image file (``m3.png``) to its bytes, only for images the cards show.
    media: dict[str, bytes]


@dataclasses.dataclass(frozen=True)
class _Notetype:
    cloze: bool
    fields: tuple[str, ...]
    # Template ordinal to (question format, answer format).
    templates: dict[int, tuple[str, str]]


def read_apkg(path: Path) -> PackageContents:
    try:
        with zipfile.ZipFile(path) as package:
            names = set(package.namelist())
            if COLLECTION not in names:
                if any(name in names for name in LEGACY_COLLECTIONS):
                    raise AnkiPackageError(
                        "This deck uses Anki's legacy package format, which Socra does not read yet. "
                        "Export it again from a current Anki with 'Support older Anki versions' turned off."
                    )
                raise AnkiPackageError("The file has no Anki collection; it is not an .apkg deck.")
            collection = _zstd(_member(package, COLLECTION, MAX_COLLECTION_BYTES), MAX_COLLECTION_BYTES)
            media_names = _media_names(package) if MEDIA in names else []
            cards, skipped, wanted = _read_collection(collection, media_names)
            media = _read_media(package, wanted, names)
    except zipfile.BadZipFile as exc:
        raise AnkiPackageError("The file is not a zip archive, so it is not an .apkg deck.") from exc
    cards = tuple(dataclasses.replace(
        card,
        question_images=tuple(name for name in card.question_images if name in media),
        answer_images=tuple(name for name in card.answer_images if name in media),
    ) for card in cards)
    return PackageContents(cards=cards, skipped=skipped, media=media)


# ---------------------------------------------------------------------------
# Zip members and compression
# ---------------------------------------------------------------------------

def _member(package: zipfile.ZipFile, name: str, limit: int) -> bytes:
    with package.open(name) as member:
        data = member.read(limit + 1)
    if len(data) > limit:
        raise AnkiPackageError(f"{name} is larger than Socra accepts.")
    return data


def _zstd(data: bytes, limit: int) -> bytes:
    try:
        return zstd_codec.decompress(data, limit)
    except zstd_codec.ZstdError as exc:
        raise AnkiPackageError(f"The deck data could not be decompressed: {exc}") from exc


def _media_names(package: zipfile.ZipFile) -> list[str]:
    """Entry i's file name, in order; zip member ``str(i)`` holds that file."""
    raw = _zstd(_member(package, MEDIA, MAX_MEDIA_MAP_BYTES), MAX_MEDIA_MAP_BYTES)
    names: list[str] = []
    try:
        for number, value in _protobuf_fields(raw):
            if number == 1 and isinstance(value, bytes):
                name = next((v for n, v in _protobuf_fields(value) if n == 1 and isinstance(v, bytes)), b"")
                names.append(name.decode("utf-8", errors="replace"))
    except ValueError as exc:
        raise AnkiPackageError("The deck's media list is corrupt.") from exc
    return names


def _read_media(package: zipfile.ZipFile, wanted: dict[int, str], names: set[str]) -> dict[str, bytes]:
    media: dict[str, bytes] = {}
    total = 0
    for index, renamed in sorted(wanted.items()):
        member = str(index)
        if member not in names:
            continue
        data = _member(package, member, MAX_IMAGE_BYTES)
        if zstd_codec.is_zstd(data):
            try:
                data = zstd_codec.decompress(data, MAX_IMAGE_BYTES)
            except zstd_codec.ZstdError:
                continue
        total += len(data)
        if total > MAX_MEDIA_TOTAL_BYTES:
            raise AnkiPackageError("The deck's images are larger than Socra accepts.")
        media[renamed] = data
    return media


def _varint(data: bytes, pos: int) -> tuple[int, int]:
    result = shift = 0
    while True:
        if pos >= len(data) or shift > 63:
            raise ValueError("bad varint")
        byte = data[pos]
        pos += 1
        result |= (byte & 0x7F) << shift
        if not byte & 0x80:
            return result, pos
        shift += 7


def _protobuf_fields(data: bytes) -> Iterator[tuple[int, int | bytes]]:
    """(field number, value) pairs of one protobuf message: ints, or bytes for length-delimited."""
    pos = 0
    while pos < len(data):
        key, pos = _varint(data, pos)
        number, wire = key >> 3, key & 7
        if wire == 0:
            value, pos = _varint(data, pos)
            yield number, value
        elif wire == 2:
            length, pos = _varint(data, pos)
            if pos + length > len(data):
                raise ValueError("truncated field")
            yield number, data[pos:pos + length]
            pos += length
        elif wire in (1, 5):
            size = 8 if wire == 1 else 4
            if pos + size > len(data):
                raise ValueError("truncated field")
            yield number, int.from_bytes(data[pos:pos + size], "little")
            pos += size
        else:
            raise ValueError(f"unsupported wire type {wire}")


def _protobuf_value(data: bytes, wanted: int, default: int | bytes) -> int | bytes:
    try:
        return next((value for number, value in _protobuf_fields(data) if number == wanted), default)
    except ValueError:
        return default


# ---------------------------------------------------------------------------
# Collection
# ---------------------------------------------------------------------------

def _unicase(a: str, b: str) -> int:
    a, b = a.casefold(), b.casefold()
    return (a > b) - (a < b)


def _read_collection(data: bytes, media_names: list[str]) -> tuple[list[Card], int, dict[int, str]]:
    handle, temp = tempfile.mkstemp(suffix=".sqlite")
    try:
        with os.fdopen(handle, "wb") as file:
            file.write(data)
        db = sqlite3.connect(f"{Path(temp).as_uri()}?mode=ro", uri=True)
        deadline = time.monotonic() + QUERY_SECONDS
        try:
            # Several schema-18 tables sort names with Anki's own collation; without it SQLite
            # refuses to query them ("no query solution").
            db.create_collation("unicase", _unicase)
            db.execute("PRAGMA trusted_schema = OFF")
            db.set_progress_handler(lambda: int(time.monotonic() > deadline), 10_000)
            return _cards(db, media_names)
        except sqlite3.DatabaseError as exc:
            if time.monotonic() > deadline:
                raise AnkiPackageError("Reading the deck's collection took too long.") from exc
            raise AnkiPackageError(f"The deck's collection could not be read: {exc}") from exc
        finally:
            db.close()
    finally:
        try:
            os.unlink(temp)
        except OSError:
            # Windows: an indexer or antivirus may hold it for a moment; the import is complete.
            logger.warning("Could not remove the temporary collection %s", temp)


def _notetypes(db: sqlite3.Connection) -> dict[int, _Notetype]:
    kinds = {ntid: _protobuf_value(config or b"", 1, 0) == _KIND_CLOZE
             for ntid, config in db.execute("SELECT id, config FROM notetypes")}
    fields: dict[int, list[tuple[int, str]]] = {}
    for ntid, ord_, name in db.execute("SELECT ntid, ord, name FROM fields"):
        fields.setdefault(ntid, []).append((ord_, name))
    templates: dict[int, dict[int, tuple[str, str]]] = {}
    for ntid, ord_, config in db.execute("SELECT ntid, ord, config FROM templates"):
        question = _protobuf_value(config or b"", 1, b"")
        answer = _protobuf_value(config or b"", 2, b"")
        if (
            isinstance(question, bytes) and isinstance(answer, bytes)
            and len(question) + len(answer) <= MAX_TEMPLATE_CHARS
        ):
            templates.setdefault(ntid, {})[ord_] = (
                question.decode("utf-8", errors="replace"), answer.decode("utf-8", errors="replace")
            )
    return {
        ntid: _Notetype(
            cloze=kinds.get(ntid, False),
            fields=tuple(name for _, name in sorted(fields.get(ntid, []))),
            templates=templates.get(ntid, {}),
        )
        for ntid in set(kinds) | set(fields) | set(templates)
    }


def _cards(db: sqlite3.Connection, media_names: list[str]) -> tuple[list[Card], int, dict[int, str]]:
    decks = {did: SEPARATOR.join(name.split(FIELD_SEPARATOR)) for did, name in db.execute("SELECT id, name FROM decks")}
    notetypes = _notetypes(db)
    media_index = {name: index for index, name in enumerate(media_names)}
    wanted: dict[int, str] = {}
    cards: list[Card] = []
    skipped = 0
    rows = db.execute(
        "SELECT c.id, CASE WHEN c.odid != 0 THEN c.odid ELSE c.did END, c.ord, n.mid, n.flds "
        "FROM cards c JOIN notes n ON n.id = c.nid ORDER BY c.id"
    )
    for card_id, deck_id, ord_, mid, flds in rows:
        if len(cards) >= MAX_CARDS:
            raise AnkiPackageError(f"The deck has more than {MAX_CARDS} cards.")
        values = flds.split(FIELD_SEPARATOR) if isinstance(flds, str) else []
        if not values or any(len(v) > MAX_FIELD_CHARS or "image-occlusion:" in v for v in values):
            skipped += 1
            continue
        sides = _render(notetypes.get(mid), values, ord_)
        # Markup left after rendering (a nested cloze, a broken template) would be read aloud.
        if sides is None or any("{{" in side or "}}" in side for side in sides):
            skipped += 1
            continue
        question, answer = (_HtmlText.of(side) for side in sides)
        if not question.text or not (answer.text or answer.images):
            skipped += 1
            continue
        question_images = _rename(question.images, media_index, wanted)
        answer_images = tuple(n for n in _rename(answer.images, media_index, wanted) if n not in question_images)
        cards.append(Card(
            id=str(card_id), deck=decks.get(deck_id, "Default"), question=question.text,
            answer=answer.text, question_images=question_images, answer_images=answer_images,
        ))
    return cards, skipped, wanted


def _rename(images: list[str], media_index: dict[str, int], wanted: dict[int, str]) -> tuple[str, ...]:
    renamed: list[str] = []
    for name in images:
        index = media_index.get(name)
        if index is None:
            # Anki writes some names percent-encoded in the HTML (a space as %20).
            name = unquote(name)
            index = media_index.get(name)
        extension = name.rsplit(".", 1)[-1].lower() if "." in name else ""
        if index is None or extension not in IMAGE_EXTENSIONS:
            continue
        wanted[index] = f"m{index}.{extension}"
        if wanted[index] not in renamed:
            renamed.append(wanted[index])
    return tuple(renamed)


# ---------------------------------------------------------------------------
# Templates
# ---------------------------------------------------------------------------

def _render(notetype: _Notetype | None, values: list[str], ord_: int) -> tuple[str, str] | None:
    """The question and answer HTML of one card; None when it has nothing to ask."""
    # A cloze note type has one template; its card ord is the cloze number minus one.
    template_ord = min(notetype.templates, default=None) if notetype and notetype.cloze else ord_
    if notetype is None or template_ord not in notetype.templates or len(notetype.fields) != len(values):
        return _render_without_template(values, ord_)
    fields = dict(zip(notetype.fields, values))
    question_format, answer_format = notetype.templates[template_ord]
    number = ord_ + 1
    if notetype.cloze and not any(int(m.group(1)) == number for v in values for m in _CLOZE.finditer(v)):
        return None
    question = _fill(question_format, fields, number, answer_side=False)
    answer = _fill(answer_format.replace("{{FrontSide}}", ""), fields, number, answer_side=True)
    return question, answer


def _render_without_template(values: list[str], ord_: int) -> tuple[str, str] | None:
    """A note whose note type is missing: the first field asks, the others answer."""
    if any(_CLOZE.search(value) for value in values):
        number = ord_ + 1
        if not any(int(m.group(1)) == number for m in _CLOZE.finditer(values[0])):
            return None
        return _cloze(values[0], number, False), "<br>".join([_cloze(values[0], number, True), *values[1:]])
    if ord_ != 0:
        return None
    return values[0], "<br>".join(values[1:])


def _fill(template: str, fields: dict[str, str], number: int, answer_side: bool) -> str:
    def has(name: str) -> bool:
        return bool(_HtmlText.of(fields.get(name.strip(), "")).text or "<img" in fields.get(name.strip(), ""))

    previous = None
    while previous != template:
        previous = template
        template = _SECTION.sub(
            lambda m: m.group(3) if has(m.group(2)) == (m.group(1) == "#") else "", template
        )

    def replace(match: re.Match[str]) -> str:
        filters, _, name = match.group(1).strip().rpartition(":")
        value = fields.get(name.strip(), "")
        if "cloze" in filters.split(":"):
            return _cloze(value, number, answer_side)
        # hint: is a collapsed reveal in Anki and type: an input box: neither is part of the question.
        if {"type", "hint"} & set(filters.split(":")):
            return ""
        return value

    return _REPLACEMENT.sub(replace, template)


def _cloze(text: str, number: int, answer_side: bool) -> str:
    """The question hides cloze ``number`` as [...] (or its hint); the answer gives what it hid."""
    if answer_side:
        hidden = [m.group(2) for m in _CLOZE.finditer(text) if int(m.group(1)) == number]
        return "; ".join(hidden)

    def replace(match: re.Match[str]) -> str:
        if int(match.group(1)) != number:
            return match.group(2)
        return f"[{match.group(3)}]" if match.group(3) else "[...]"

    return _CLOZE.sub(replace, text)


# ---------------------------------------------------------------------------
# HTML to text
# ---------------------------------------------------------------------------

class _HtmlText(HTMLParser):
    """Card HTML as plain lines, with the image sources it shows; scripts and styles dropped."""

    _BREAKS = frozenset({"br", "div", "p", "li", "tr", "hr", "h1", "h2", "h3", "h4", "h5", "h6", "ul", "ol"})
    _CELLS = frozenset({"td", "th"})

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self._parts: list[str] = []
        self._skip = 0
        self.images: list[str] = []
        self.text = ""

    @classmethod
    def of(cls, html: str) -> _HtmlText:
        parser = cls()
        parser.feed(_SOUND.sub("", html))
        parser.close()
        lines = (
            " ".join(line.replace("\xa0", " ").split()).strip(" |")
            for line in "".join(parser._parts).split("\n")
        )
        parser.text = "\n".join(line for line in lines if line)
        return parser

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if tag in ("script", "style"):
            self._skip += 1
        elif tag == "img":
            source = dict(attrs).get("src")
            if source:
                self.images.append(source)
        elif tag in self._BREAKS:
            self._parts.append("\n- " if tag == "li" else "\n")
        elif tag == "sup":
            self._parts.append("^")

    def handle_startendtag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if tag not in ("script", "style"):
            self.handle_starttag(tag, attrs)

    def handle_endtag(self, tag: str) -> None:
        if tag in ("script", "style"):
            self._skip = max(0, self._skip - 1)
        elif tag in self._BREAKS:
            self._parts.append("\n")
        elif tag in self._CELLS:
            self._parts.append(" | ")

    def handle_data(self, data: str) -> None:
        if not self._skip:
            self._parts.append(data)
