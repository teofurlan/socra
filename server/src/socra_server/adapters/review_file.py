"""Per-deck review schedules kept in one JSON file (card id -> schedule dict)."""
from __future__ import annotations

import json
import logging
import os
import tempfile
import threading
from pathlib import Path
from typing import Any

from socra_server.adapters.preferences_file import _retrying

logger = logging.getLogger(__name__)


class ReviewFile:
    """Read and update the schedules of one deck's cards.

    Writes replace the file atomically; ``update`` is serialized by a lock, so
    concurrent updates in one process do not lose each other.
    """

    def __init__(self, path: Path) -> None:
        self.path = path
        self._lock = threading.Lock()

    def read(self) -> dict[str, dict[str, Any]]:
        """The stored schedules. A missing or corrupt file reads as empty; a file
        that exists but stays unreadable raises OSError, so nobody mistakes it for
        an empty one and overwrites it."""
        try:
            text = _retrying(lambda: self.path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            return {}
        try:
            data = json.loads(text)
        except (ValueError, RecursionError) as exc:
            logger.warning("Ignoring corrupt review file %s: %s", self.path, exc)
            return {}
        if not isinstance(data, dict):
            logger.warning("Ignoring review file %s: expected an object", self.path)
            return {}
        return {k: v for k, v in data.items() if isinstance(k, str) and isinstance(v, dict)}

    def update(self, card_id: str, schedule: dict[str, Any]) -> dict[str, dict[str, Any]]:
        """Store ``schedule`` for ``card_id`` and return all stored schedules.

        Raises OSError, writing nothing, when the file cannot be read or replaced.
        """
        with self._lock:
            reviews = self.read()
            reviews[card_id] = schedule
            self.path.parent.mkdir(parents=True, exist_ok=True)
            fd, tmp = tempfile.mkstemp(dir=self.path.parent, prefix=".reviews-", suffix=".json")
            try:
                with os.fdopen(fd, "w", encoding="utf-8") as fh:
                    json.dump(reviews, fh, indent=2, sort_keys=True)
                _retrying(lambda: os.replace(tmp, self.path))
            except BaseException:
                Path(tmp).unlink(missing_ok=True)
                raise
            return reviews
