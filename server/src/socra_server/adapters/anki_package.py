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
import functools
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
# The most the readability pass unpacks (and lets go again) before the import is refused. It sees
# images that no card keeps, so it is above MAX_MEDIA_TOTAL_BYTES, which counts kept media only;
# without it a small package of highly compressible images could cost gigabytes of work.
MAX_MEDIA_SCAN_BYTES = 2 * MAX_MEDIA_TOTAL_BYTES
MAX_CARDS = 50_000
# A field or template longer than this is not a study card; its note is skipped, which also keeps
# the template and cloze patterns away from inputs long enough to make them slow.
MAX_FIELD_CHARS = 200_000
MAX_TEMPLATE_CHARS = 50_000
# One side of a card never grows past this while its template is filled in (a field of the largest
# size, a few times over); a card that would is skipped before its text is built.
MAX_SIDE_CHARS = 500_000
# All the question and answer text of one import; real decks hold a few megabytes.
MAX_TOTAL_TEXT_CHARS = 64 * 1024 * 1024
# Sections nested deeper than this are not a study card's template.
MAX_SECTION_DEPTH = 32
# A deck path deeper than this is cut to its first levels, so its cards sit in the deepest deck
# kept; real collections nest a handful of levels.
MAX_DECK_DEPTH = 16
# Reading the collection stops after this long: a hostile file can define endless queries.
QUERY_SECONDS = 30.0
# Images a scene may show; never SVG (it can carry script) or anything else.
IMAGE_EXTENSIONS = frozenset({"png", "jpg", "jpeg", "gif", "webp", "bmp"})

FIELD_SEPARATOR = "\x1f"
# Templates and cloze fields are scanned by hand (``_parse_template``, ``_cloze_spans``): a regular
# expression with lazy groups backtracks without bound on a field of unclosed markers.
_CLOZE_HEAD = re.compile(r"\{\{c(\d{1,4})::")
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
    # Template ordinal to its parsed (question, answer), filled on first use so each template is
    # parsed once however many cards use it; None for a template that cannot be parsed.
    _parsed: dict[int, tuple[list, list] | None] = dataclasses.field(
        default_factory=dict, compare=False, repr=False
    )

    def compiled(self, ordinal: int) -> tuple[list, list] | None:
        if ordinal not in self._parsed:
            question, answer = self.templates[ordinal]
            try:
                self._parsed[ordinal] = (
                    _parse_template(question), _parse_template(answer.replace("{{FrontSide}}", ""))
                )
            except _TemplateError:
                self._parsed[ordinal] = None
        return self._parsed[ordinal]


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
            # Which images can be read is found first without keeping them, so that a card dropped
            # for lacking one neither loads its other images nor counts them toward the budget.
            readable = _readable_media(package, wanted, names)
            cards, skipped = _without_lost_images(cards, skipped, readable)
            shown = {name for card in cards for name in (*card.question_images, *card.answer_images)}
            media = _read_media(package, {i: n for i, n in wanted.items() if n in shown}, names)
    except zipfile.BadZipFile as exc:
        raise AnkiPackageError("The file is not a zip archive, so it is not an .apkg deck.") from exc
    return PackageContents(cards=tuple(cards), skipped=skipped, media=media)


def _without_lost_images(cards: list[Card], skipped: int, readable: set[str]) -> tuple[list[Card], int]:
    """Images that could not be read are dropped here. A card keeps a count of what it lost, and
    one left with nothing to say as its answer is skipped."""
    kept: list[Card] = []
    for card in cards:
        question_images = tuple(name for name in card.question_images if name in readable)
        answer_images = tuple(name for name in card.answer_images if name in readable)
        if not card.answer and not answer_images:
            skipped += 1
            continue
        kept.append(dataclasses.replace(
            card,
            question_images=question_images,
            answer_images=answer_images,
            question_missing_images=card.question_missing_images + len(card.question_images) - len(question_images),
            answer_missing_images=card.answer_missing_images + len(card.answer_images) - len(answer_images),
        ))
    return kept, skipped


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


def _image(package: zipfile.ZipFile, index: int, names: set[str]) -> bytes | None:
    """The bytes of media file ``index``; None when the package lacks it or it cannot be unpacked."""
    member = str(index)
    if member not in names:
        return None
    data = _member(package, member, MAX_IMAGE_BYTES)
    if zstd_codec.is_zstd(data):
        try:
            data = zstd_codec.decompress(data, MAX_IMAGE_BYTES)
        except zstd_codec.ZstdError:
            return None
    return data


def _readable_media(package: zipfile.ZipFile, wanted: dict[int, str], names: set[str]) -> set[str]:
    """The renamed images that can be read, each unpacked and let go again (one at a time). The
    bytes unpacked here are budgeted by MAX_MEDIA_SCAN_BYTES; going past it refuses the import."""
    readable: set[str] = set()
    scanned = 0
    for index, renamed in wanted.items():
        data = _image(package, index, names)
        # A member that fails to unpack may have cost up to a whole image of work: charge that.
        if data is None:
            scanned += MAX_IMAGE_BYTES if str(index) in names else 0
        else:
            scanned += len(data)
        if scanned > MAX_MEDIA_SCAN_BYTES:
            raise AnkiPackageError("The deck's images are larger than Socra accepts.")
        if data is not None:
            readable.add(renamed)
    return readable


def _read_media(package: zipfile.ZipFile, wanted: dict[int, str], names: set[str]) -> dict[str, bytes]:
    media: dict[str, bytes] = {}
    total = 0
    for index, renamed in sorted(wanted.items()):
        data = _image(package, index, names)
        if data is None:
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
    decks = {
        did: SEPARATOR.join(name.split(FIELD_SEPARATOR, MAX_DECK_DEPTH)[:MAX_DECK_DEPTH])
        for did, name in db.execute("SELECT id, name FROM decks")
    }
    notetypes = _notetypes(db)
    media_index = {name: index for index, name in enumerate(media_names)}
    wanted: dict[int, str] = {}
    cards: list[Card] = []
    skipped = 0
    text_chars = 0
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
        found: dict[int, str] = {}
        question_images, question_lost = _rename(question.images, media_index, found)
        answer_shown, answer_lost = _rename(answer.images, media_index, found)
        answer_images = tuple(n for n in answer_shown if n not in question_images)
        if not question.text or not (answer.text or answer_images):
            skipped += 1
            continue
        deck_name = decks.get(deck_id, "Default")
        # Everything stored per card counts: the deck path is repeated on each of its cards.
        text_chars += (
            len(question.text) + len(answer.text) + len(deck_name)
            + sum(len(name) for name in question_images + answer_images)
        )
        if text_chars > MAX_TOTAL_TEXT_CHARS:
            raise AnkiPackageError("The deck has more text than Socra accepts.")
        # Only a card that is kept asks for its images to be loaded.
        wanted.update(found)
        cards.append(Card(
            id=str(card_id), deck=deck_name, question=question.text,
            answer=answer.text, question_images=question_images, answer_images=answer_images,
            question_missing_images=question_lost, answer_missing_images=answer_lost,
        ))
    return cards, skipped, wanted


def _rename(
    images: list[str], media_index: dict[str, int], wanted: dict[int, str]
) -> tuple[tuple[str, ...], int]:
    """The renamed images a side shows, and how many distinct ones could not be used (unknown to
    the package, or not a supported image type)."""
    renamed: list[str] = []
    lost: set[str] = set()
    for name in images:
        index = media_index.get(name)
        if index is None:
            # Anki writes some names percent-encoded in the HTML (a space as %20).
            name = unquote(name)
            index = media_index.get(name)
        extension = name.rsplit(".", 1)[-1].lower() if "." in name else ""
        if index is None or extension not in IMAGE_EXTENSIONS:
            lost.add(name)
            continue
        wanted[index] = f"m{index}.{extension}"
        if wanted[index] not in renamed:
            renamed.append(wanted[index])
    return tuple(renamed), len(lost)


# ---------------------------------------------------------------------------
# Templates
# ---------------------------------------------------------------------------

class _TemplateError(ValueError):
    """A template that is not a study card's (sections nested absurdly deep)."""


class _TooLong(Exception):
    """One side of a card outgrew ``MAX_SIDE_CHARS`` while its template was filled in."""


# A parsed template is a list of nodes: ("text", str), ("field", filters, name) and
# ("section", shown_when_filled, name, nodes).
_Node = tuple


def _parse_template(template: str) -> list[_Node]:
    """The nodes of a template in one pass: every ``}}`` is looked up once, so a template of
    unclosed markers costs time in proportion to its length. A marker that does not pair up
    (a stray ``{{/x}}``, a section never closed) stays as literal text."""
    root: list[_Node] = []
    # Open sections: [name, shown_when_filled, nodes so far, the opening tag as written].
    stack: list[list] = []
    open_names: dict[str, int] = {}

    def emit(node: _Node) -> None:
        (stack[-1][2] if stack else root).append(node)

    def emit_text(text: str) -> None:
        if text:
            emit(("text", text))

    def unwind(until: str | None) -> None:
        """Close open sections down to the one named ``until``; the others become literal text."""
        while stack:
            name, positive, nodes, opening = stack.pop()
            open_names[name] -= 1
            parent = stack[-1][2] if stack else root
            if name == until:
                parent.append(("section", positive, name, nodes))
                return
            parent.append(("text", opening))
            parent.extend(nodes)

    pos = 0
    while True:
        end = template.find("}}", pos)
        if end < 0:
            break
        # The innermost "{{" before this "}}": whatever lies between pos and it is plain text.
        start = template.rfind("{{", pos, end)
        if start < 0:
            emit_text(template[pos:end + 2])
            pos = end + 2
            continue
        emit_text(template[pos:start])
        pos = end + 2
        content = template[start + 2:end]
        tag = template[start:pos]
        kind, rest = content[:1], content[1:].strip()
        if not content or "}" in content:
            emit_text(tag)
        elif kind in ("#", "^"):
            if not rest:
                emit_text(tag)
                continue
            if len(stack) >= MAX_SECTION_DEPTH:
                raise _TemplateError("sections nested too deep")
            stack.append([rest, kind == "#", [], tag])
            open_names[rest] = open_names.get(rest, 0) + 1
        elif kind == "/":
            if rest and open_names.get(rest):
                unwind(rest)
            else:
                emit_text(tag)
        else:
            filters, _, name = content.strip().rpartition(":")
            emit(("field", tuple(filters.split(":")) if filters else (), name.strip()))
    emit_text(template[pos:])
    unwind(None)
    return root


def _render(notetype: _Notetype | None, values: list[str], ord_: int) -> tuple[str, str] | None:
    """The question and answer HTML of one card; None when it has nothing to ask."""
    # A cloze note type has one template; its card ord is the cloze number minus one.
    template_ord = min(notetype.templates, default=None) if notetype and notetype.cloze else ord_
    if notetype is None or template_ord not in notetype.templates or len(notetype.fields) != len(values):
        return _render_without_template(values, ord_)
    fields = dict(zip(notetype.fields, values))
    number = ord_ + 1
    if notetype.cloze and not any(n == number for v in values for _, _, n, _, _ in _cloze_spans(v)):
        return None
    compiled = notetype.compiled(template_ord)
    if compiled is None:
        return None
    try:
        return (
            _fill(compiled[0], fields, number, answer_side=False),
            _fill(compiled[1], fields, number, answer_side=True),
        )
    except _TooLong:
        return None


def _render_without_template(values: list[str], ord_: int) -> tuple[str, str] | None:
    """A note whose note type is missing: the first field asks, the others answer."""
    if any(_cloze_spans(value) for value in values):
        number = ord_ + 1
        if not any(n == number for _, _, n, _, _ in _cloze_spans(values[0])):
            return None
        return _cloze(values[0], number, False), "<br>".join([_cloze(values[0], number, True), *values[1:]])
    if ord_ != 0:
        return None
    return values[0], "<br>".join(values[1:])


def _fill(nodes: list[_Node], fields: dict[str, str], number: int, answer_side: bool) -> str:
    """One side of a card. The output is measured piece by piece and the fill stops at
    ``MAX_SIDE_CHARS``, so a template repeating a huge field never builds its text."""
    parts: list[str] = []
    room = MAX_SIDE_CHARS
    filled: dict[str, bool] = {}

    def has(name: str) -> bool:
        if name not in filled:
            value = fields.get(name, "")
            filled[name] = bool(_HtmlText.of(value).text or "<img" in value)
        return filled[name]

    def value_of(filters: tuple[str, ...], name: str) -> str:
        value = fields.get(name, "")
        if "cloze" in filters:
            return _cloze(value, number, answer_side)
        # hint: is a collapsed reveal in Anki and neither it nor type: (an input box) is part of
        # the question; on the answer side type: shows what was to be typed.
        if "hint" in filters or ("type" in filters and not answer_side):
            return ""
        return value

    def walk(items: list[_Node]) -> None:
        nonlocal room
        for node in items:
            if node[0] == "section":
                if has(node[2]) == node[1]:
                    walk(node[3])
                continue
            text = node[1] if node[0] == "text" else value_of(node[1], node[2])
            room -= len(text)
            if room < 0:
                raise _TooLong
            parts.append(text)

    walk(nodes)
    return "".join(parts)


@functools.lru_cache(maxsize=16)
def _cloze_spans(text: str) -> tuple[tuple[int, int, int, str, str], ...]:
    """Each ``{{cN::text::hint}}`` of a field as (start, end, N, text, hint). One pass, each
    ``}}`` looked up once; an unclosed marker (and any after it) is plain text. Nested clozes end
    at the first ``}}``, which leaves markup behind that the card is skipped for."""
    spans = []
    pos = 0
    while True:
        start = text.find("{{c", pos)
        if start < 0:
            break
        head = _CLOZE_HEAD.match(text, start)
        if head is None:
            pos = start + 3
            continue
        end = text.find("}}", head.end())
        if end < 0:
            break
        body, separator, hint = text[head.end():end].partition("::")
        spans.append((start, end + 2, int(head.group(1)), body, hint if separator else ""))
        pos = end + 2
    return tuple(spans)


def _cloze(text: str, number: int, answer_side: bool) -> str:
    """The question hides cloze ``number`` as [...] (or its hint); the answer gives what it hid."""
    spans = _cloze_spans(text)
    if answer_side:
        return "; ".join(body for _, _, n, body, _ in spans if n == number)
    parts: list[str] = []
    pos = 0
    for start, end, n, body, hint in spans:
        parts.append(text[pos:start])
        parts.append(body if n != number else (f"[{hint}]" if hint else "[...]"))
        pos = end
    parts.append(text[pos:])
    return "".join(parts)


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
