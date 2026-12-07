"""Match a spoken or typed answer to one of a question's options — pure, no I/O."""
from __future__ import annotations

import re
import unicodedata
from difflib import SequenceMatcher

FUZZY_THRESHOLD = 0.8
# Shorter options ("No") sit within 0.8 of common near-words ("now", "not")
FUZZY_MIN_LENGTH = 4
MAX_OPTIONS = 10

_ORDINAL_WORDS = {
    1: ("1", "uno", "una", "primero", "primera", "primer", "one", "first"),
    2: ("2", "dos", "segundo", "segunda", "two", "second"),
    3: ("3", "tres", "tercero", "tercera", "tercer", "three", "third"),
    4: ("4", "cuatro", "cuarto", "cuarta", "four", "fourth"),
    5: ("5", "cinco", "quinto", "quinta", "five", "fifth"),
    6: ("6", "seis", "sexto", "sexta", "six", "sixth"),
    7: ("7", "siete", "septimo", "septima", "seven", "seventh"),
    8: ("8", "ocho", "octavo", "octava", "eight", "eighth"),
    9: ("9", "nueve", "noveno", "novena", "nine", "ninth"),
    10: ("10", "diez", "decimo", "decima", "ten", "tenth"),
}
_ORDINALS = {word: n for n, words in _ORDINAL_WORDS.items() for word in words}

# Words that may surround an ordinal without changing what it means ("la opcion dos").
_FILLERS = frozenset(
    "la el lo los opcion option numero number the a de por con elijo quiero voy "
    "prefiero me quedo i choose pick take will ill go with want".split()
)


def normalize(text: str) -> str:
    """Lowercase, strip accents and punctuation, collapse whitespace."""
    decomposed = unicodedata.normalize("NFKD", text.lower())
    plain = "".join(ch for ch in decomposed if not unicodedata.combining(ch))
    return " ".join(re.sub(r"[^a-z0-9]+", " ", plain).split())


def _ordinal_index(tokens: list[str]) -> int | None:
    """Position named by an answer that is only an ordinal plus filler words."""
    numbers = [t for t in tokens if t not in _FILLERS]
    if len(numbers) != 1 or numbers[0] not in _ORDINALS:
        return None
    return _ORDINALS[numbers[0]] - 1


def match_option(transcript: str, options: list[str]) -> str | None:
    """Return the one option the answer names, or None when none or several fit.

    Three rules each nominate options: an ordinal ("la segunda", "option two"),
    the whole option as words inside the answer, and a close fuzzy match of the
    whole answer to the option. The answer is a pick only when they nominate
    exactly one distinct option.
    """
    spoken = normalize(transcript)
    if not spoken or not options:
        return None
    normalized = [normalize(option) for option in options]
    position = _ordinal_index(spoken.split())
    if position is not None and position >= len(options):
        position = None
    # The whole answer being exactly one option beats a shorter option contained in it,
    # unless an ordinal names a different option ("one" for ["Two", "One"] stays ambiguous).
    exact = [i for i, option in enumerate(normalized) if option == spoken]
    if len(exact) == 1 and position in (None, exact[0]):
        return options[exact[0]]
    nominated: set[int] = set()
    if position is not None:
        nominated.add(position)

    padded = f" {spoken} "
    for i, option in enumerate(normalized):
        if not option:
            continue
        if f" {option} " in padded or (
            len(option) >= FUZZY_MIN_LENGTH
            and SequenceMatcher(None, spoken, option).ratio() >= FUZZY_THRESHOLD
        ):
            nominated.add(i)

    if len(nominated) != 1:
        return None
    return options[nominated.pop()]


def parse_options(options: object, multiple: bool) -> tuple[list[str], list[dict]]:
    """Validate the options of a question; returns (stripped options, errors).

    ``options`` None means no options. ``multiple`` without options is an error,
    so a host never believes it asked for a multi-select that the page cannot show.
    """
    if options is None:
        if multiple:
            return [], [{"field": "multiple", "message": "multiple needs options"}]
        return [], []
    if not isinstance(options, list) or not options:
        return [], [{"field": "options", "message": "options must be a non-empty list of strings"}]
    errors: list[dict] = []
    if len(options) > MAX_OPTIONS:
        errors.append({"field": "options", "message": f"at most {MAX_OPTIONS} options"})
    cleaned: list[str] = []
    seen: set[str] = set()
    for i, option in enumerate(options):
        if not isinstance(option, str) or not option.strip():
            errors.append({"field": f"options[{i}]", "message": "must be a non-empty string"})
            continue
        option = option.strip()
        if option.casefold() in seen:
            errors.append({"field": f"options[{i}]", "message": f"duplicate option {option!r}"})
            continue
        seen.add(option.casefold())
        cleaned.append(option)
    return ([] if errors else cleaned), errors
