"""Per-deck review schedules kept in one JSON file (card id -> schedule dict)."""
from __future__ import annotations

import json
import logging
import os
import tempfile
import threading
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from socra_server.adapters.preferences_file import _retrying

logger = logging.getLogger(__name__)

# One lock per resolved file path, shared by every ``ReviewFile`` on it and by whoever replaces
# the deck folder (``DeckStore.save``), so a read-modify-write never interleaves with another.
_locks: dict[Path, threading.RLock] = {}
_locks_guard = threading.Lock()


def lock_for(path: Path) -> threading.RLock:
    """The lock that serializes every change to the review file at ``path``."""
    key = path.resolve()
    with _locks_guard:
        return _locks.setdefault(key, threading.RLock())


class ReviewFile:
    """Read and update the schedules of one deck's cards.

    Writes replace the file atomically; ``update`` is serialized by a lock shared by every
    instance on the same path, so concurrent updates in one process do not lose each other.
    """

    def __init__(self, path: Path) -> None:
        self.path = path
        self._lock = lock_for(path)

    def read(self) -> dict[str, dict[str, Any]]:
        """The stored schedules. A missing or corrupt file reads as empty; a file
        that exists but stays unreadable raises OSError, so nobody mistakes it for
        an empty one and overwrites it. Reads wait for a folder swap in progress (``DeckStore.save``),
        so they never see the gap in which the file is missing."""
        with self._lock:
            return self._load()[0]

    def _load(self) -> tuple[dict[str, dict[str, Any]], bool]:
        """The schedules and whether the file exists but is corrupt."""
        try:
            text = _retrying(lambda: self.path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            return {}, False
        except UnicodeDecodeError as exc:
            logger.warning("Ignoring review file %s that is not UTF-8: %s", self.path, exc)
            return {}, True
        try:
            data = json.loads(text)
        except (ValueError, RecursionError) as exc:
            logger.warning("Ignoring corrupt review file %s: %s", self.path, exc)
            return {}, True
        if not isinstance(data, dict):
            logger.warning("Ignoring review file %s: expected an object", self.path)
            return {}, True
        return {k: v for k, v in data.items() if isinstance(k, str) and isinstance(v, dict)}, False

    def _keep_corrupt_aside(self) -> None:
        stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
        aside = self.path.with_name(f"{self.path.name}.corrupt-{stamp}")
        _retrying(lambda: os.replace(self.path, aside))
        logger.warning("Moved the corrupt review file %s to %s before writing a new one", self.path, aside)

    def update(self, card_id: str, schedule: dict[str, Any]) -> dict[str, dict[str, Any]]:
        """Store ``schedule`` for ``card_id`` and return all stored schedules.

        A corrupt existing file is first renamed to ``reviews.json.corrupt-<UTC time>``, so its
        bytes survive. The folder is never created here: when it is gone (the deck was removed)
        this raises OSError, writing nothing, as it does when the file cannot be read or replaced.
        """
        with self._lock:
            reviews, corrupt = self._load()
            reviews[card_id] = schedule
            if not self.path.parent.is_dir():
                raise FileNotFoundError(f"The folder of {self.path.name} does not exist")
            if corrupt:
                self._keep_corrupt_aside()
            fd, tmp = tempfile.mkstemp(dir=self.path.parent, prefix=".reviews-", suffix=".json")
            try:
                with os.fdopen(fd, "w", encoding="utf-8") as fh:
                    json.dump(reviews, fh, indent=2, sort_keys=True)
                _retrying(lambda: os.replace(tmp, self.path))
            except BaseException:
                Path(tmp).unlink(missing_ok=True)
                raise
            return reviews
