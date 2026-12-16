"""Imported decks on disk: one folder per deck under Socra's per-user data folder.

``<root>/<deck-id>/deck.json`` holds the cards as plain text, ``<root>/<deck-id>/media/`` the
images they show and ``<root>/<deck-id>/reviews.json`` the review schedules (see ``ReviewFile``). A deck folder is written under a temporary name and renamed into
place, so a folder that exists is complete.
"""
from __future__ import annotations

import json
import logging
import os
import re
import shutil
import uuid
from pathlib import Path

from socra_server.adapters.preferences_file import _retrying
from socra_server.adapters.review_file import lock_for
from socra_server.domain.decks import Card, Deck

logger = logging.getLogger(__name__)

FORMAT = 1
DECK_ID = re.compile(r"[0-9a-f]{16}")
REVIEWS_FILE = "reviews.json"
_MEDIA_NAME = re.compile(r"m[0-9]{1,6}\.[a-z]{3,4}")


def default_decks_dir() -> Path:
    override = os.environ.get("SOCRA_DECKS_DIR")
    if override:
        return Path(override)
    return Path(os.environ.get("LOCALAPPDATA") or Path.home() / ".cache") / "Socra" / "decks"


class DeckStore:
    def __init__(self, root: Path | None = None) -> None:
        self.root = default_decks_dir() if root is None else root

    def _folder(self, deck_id: str) -> Path:
        if not DECK_ID.fullmatch(deck_id):
            raise ValueError(f"Invalid deck id: {deck_id!r}")
        return self.root / deck_id

    def reviews_path(self, deck_id: str) -> Path:
        """Where the review schedules of a deck live (``reviews.json``, next to ``deck.json``)."""
        return self._folder(deck_id) / REVIEWS_FILE

    def load(self, deck_id: str) -> Deck | None:
        """The stored deck; None when it was never imported or its file is unreadable."""
        try:
            path = self._folder(deck_id) / "deck.json"
        except ValueError:
            return None
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
            if data.get("format") != FORMAT:
                return None
            return Deck(
                id=deck_id,
                name=str(data["name"]),
                skipped=int(data.get("skipped", 0)),
                cards=tuple(
                    Card(
                        id=str(c["id"]), deck=str(c["deck"]), question=str(c["question"]),
                        answer=str(c["answer"]),
                        question_images=tuple(c.get("question_images", ())),
                        answer_images=tuple(c.get("answer_images", ())),
                        question_missing_images=int(c.get("question_missing_images", 0)),
                        answer_missing_images=int(c.get("answer_missing_images", 0)),
                    )
                    for c in data["cards"]
                ),
            )
        except FileNotFoundError:
            return None
        except (OSError, ValueError, KeyError, TypeError, AttributeError):
            logger.warning("Imported deck %s is unreadable", deck_id, exc_info=True)
            return None

    def save(self, deck: Deck, media: dict[str, bytes]) -> None:
        folder = self._folder(deck.id)
        self.root.mkdir(parents=True, exist_ok=True)
        staging = self.root / f".{deck.id}.{uuid.uuid4().hex}.tmp"
        try:
            (staging / "media").mkdir(parents=True)
            for name, data in media.items():
                if not _MEDIA_NAME.fullmatch(name):
                    raise ValueError(f"Invalid media name: {name!r}")
                (staging / "media" / name).write_bytes(data)
            document = {
                "format": FORMAT,
                "name": deck.name,
                "skipped": deck.skipped,
                "cards": [
                    {
                        "id": c.id, "deck": c.deck, "question": c.question, "answer": c.answer,
                        "question_images": list(c.question_images), "answer_images": list(c.answer_images),
                        "question_missing_images": c.question_missing_images,
                        "answer_missing_images": c.answer_missing_images,
                    }
                    for c in deck.cards
                ],
            }
            (staging / "deck.json").write_text(json.dumps(document, ensure_ascii=False), encoding="utf-8")
            # The same lock as ReviewFile's, so a grade cannot land between copying the review
            # file and replacing the folder (it would be lost), nor in the gap with no folder.
            with lock_for(folder / REVIEWS_FILE):
                self._replace(folder, staging)
        finally:
            if staging.exists():
                shutil.rmtree(staging, ignore_errors=True)

    def _replace(self, folder: Path, staging: Path) -> None:
        """Put ``staging`` in the place of ``folder``. The old folder is renamed aside, not deleted,
        until the new one is in place, and comes back if that fails, so the review schedules it
        holds are never left only in a staging folder that is about to be removed."""
        if not folder.exists():
            _retrying(lambda: staging.rename(folder))
            return
        # Saving a deck again must not erase what the user has already learned of it.
        kept = folder / REVIEWS_FILE
        if kept.is_file():
            shutil.copy2(kept, staging / REVIEWS_FILE)
        backup = self.root / f".{folder.name}.{uuid.uuid4().hex}.old"
        _retrying(lambda: folder.rename(backup))
        try:
            _retrying(lambda: staging.rename(folder))
        except BaseException:
            _retrying(lambda: backup.rename(folder))
            raise
        try:
            shutil.rmtree(backup)
        except OSError:
            logger.warning("The previous copy of deck %s was left at %s", folder.name, backup, exc_info=True)
