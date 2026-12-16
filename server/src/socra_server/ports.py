"""Port protocols — pure interfaces; no implementation details."""
from __future__ import annotations

from collections.abc import AsyncIterator, Mapping
from datetime import datetime
from pathlib import Path
from typing import Any, Protocol, runtime_checkable

from socra_server.domain.agent import (
    AgentEvent,
    BackendStatus,
    CommandOption,
    ModelOption,
    PermissionRequest,
)
from socra_server.domain.modes import Mode


@runtime_checkable
class SpeechSynthesizer(Protocol):
    """Synthesize text to WAV bytes."""

    def synthesize(self, text: str) -> bytes:
        """Return raw WAV bytes for the given text."""
        ...


@runtime_checkable
class SpeechRecognizer(Protocol):
    """Transcribe WAV bytes to text."""

    def transcribe(self, wav_bytes: bytes, prompt: str = "") -> str:
        """Return verbatim transcript.  Empty string when audio is silent."""
        ...


class PermissionDecider(Protocol):
    """Ask the user about a tool call; True allows it, False denies it."""

    async def __call__(self, request: PermissionRequest) -> bool:
        ...


@runtime_checkable
class AgentConversation(Protocol):
    """One agent session in one working folder."""

    def send(self, text: str) -> AsyncIterator[AgentEvent]:
        """Send one user turn and stream its events until ReplyDone or AgentError."""
        ...

    async def interrupt(self) -> None:
        """Stop the turn in progress, if any."""
        ...

    async def commands(self) -> list[CommandOption]:
        """Slash commands and skills this session accepts as text; empty when it lists none."""
        ...

    async def close(self) -> None:
        ...


class SocraToolbox(Protocol):
    """What Socra's own tools do inside an agent session (see ``socra_tools``)."""

    async def switch_mode(self, target: str) -> str:
        """Ask the user to confirm a switch to ``target``; returns text for the agent."""
        ...

    async def record_exam_result(
        self, question: str, verdict: str, note: str, card: str = "", attempt: int | None = None
    ) -> str:
        """Record a verdict; with ``card`` it also grades that deck card (a miss comes back later).
        ``attempt`` is the ask of that card the verdict answers; another one is refused."""
        ...

    async def import_deck(self, path: str) -> str:
        """Import an Anki package; returns JSON text with the deck id and its subdecks."""
        ...

    async def start_deck(
        self, deck: str, subdeck: str = "", mode: str = "review", new_limit: int = 20,
    ) -> str:
        """Start an exam on an imported deck or one of its subdecks: ``review`` (due cards, then
        up to ``new_limit`` new ones, scheduled) or ``cram`` (all cards, no schedule); returns JSON text."""
        ...

    async def next_card(self, skip: bool = False, attempt: int | None = None) -> str:
        """Draw the next card of the deck exam, or its score at the end; ``skip`` drops the
        ungraded card drawn before instead of asking it again, and ``attempt`` names the draw to
        drop (another one refuses the skip). Returns JSON text; a finished review session also
        reports ``due_tomorrow``."""
        ...

    async def search_transcript(self, query: str, limit: int) -> list[Any]:
        """Hits (``turn``, ``role``, ``snippet``) from the previous session's transcript."""
        ...

    async def present(self, scene: Any) -> str:
        """Play a narrated scene on the page; returns how it ended, as text for the agent."""
        ...

    async def clear_scene(self) -> str:
        """Remove the finished scene from the page; returns text for the agent."""
        ...

    async def point_at(self, targets: Any) -> str:
        """Highlight objects of the finished scene on the page; returns text for the agent."""
        ...

    async def show_result(self, args: Any) -> str:
        """Apply one structure operation to the finished scene on the page; returns its outcome."""
        ...

    async def replay_step(self, args: Any) -> str:
        """Play one step of the finished scene again with a new explanation; returns how it ended."""
        ...


@runtime_checkable
class AgentBackend(Protocol):
    """An agent Socra can drive (Claude Code first; Pi or a direct API later)."""

    id: str
    label: str
    # True when ``open`` honours ``mode`` and ``toolbox`` (instructions plus Socra tools).
    supports_modes: bool

    def models(self) -> list[ModelOption]:
        ...

    async def check(self) -> BackendStatus:
        """Report whether the backend can run now, without starting a session."""
        ...

    async def open(
        self,
        model: str,
        cwd: Path,
        decide_permission: PermissionDecider,
        *,
        mode: Mode | None = None,
        toolbox: SocraToolbox | None = None,
    ) -> AgentConversation:
        """Start a conversation; ``decide_permission`` answers tool calls that need approval.

        ``mode`` and ``toolbox`` are passed only when ``supports_modes`` is true.
        """
        ...


class ReviewScheduler(Protocol):
    """Turns a graded answer into the card's next schedule (an opaque, JSON-safe dict)."""

    def review(self, schedule: Mapping[str, Any] | None, verdict: str, now: datetime) -> dict[str, Any]:
        """The schedule after answering at ``now``; ``schedule`` is None for a new card.
        A malformed schedule starts the card over as new."""
        ...

    def due_or_none(self, schedule: Mapping[str, Any] | None) -> datetime | None:
        """When the card is due (timezone-aware UTC); None for a new card (no schedule or a malformed one)."""
        ...
