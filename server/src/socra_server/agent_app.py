"""Application service for agent mode: Socra drives an agent by voice.

In exam mode the MCP client drives Socra. Here it is the other way around:
the page sends dictated turns, this service forwards them to the selected
AgentBackend, streams the reply back to the page and speaks the final answer.
Tool calls the backend wants approved are shown on the page as Allow / Deny.
"""
from __future__ import annotations

import asyncio
import base64
import binascii
import json
import logging
from collections.abc import Callable
from pathlib import Path
from typing import Any

from socra_server.adapters.turn_audio_log import save_turn_audio
from socra_server.adapters.whisper_stt import is_valid_answer
from socra_server.domain.pointing import validate_targets
from socra_server.domain.prediction import predict
from socra_server.domain.scene import Scene, parse_scene
from socra_server.domain.walkthrough import parse_command
from socra_server.walkthrough import WalkthroughRunner
from socra_server.agent_registry import BackendRegistry, UnknownSelection
from socra_server.app import get_wav_duration
from socra_server.deck_session import DeckSession
from socra_server.domain.agent import (
    AgentError,
    AgentSelection,
    CommandOption,
    PermissionRequest,
    ReplyDone,
    TextChunk,
    TextDelta,
    ToolActivity,
)
from socra_server.domain.commands import spoken_command
from socra_server.domain.handoff import (
    SUMMARY_PROMPT,
    HandoffSummary,
    InvalidSummary,
    SessionFacts,
    Turn,
    last_turns,
    parse_summary,
    render_seed,
    retry_prompt,
)
from socra_server.domain.modes import CLEAR_SCENE, DEFAULT_MODE, UnknownMode, get_mode
from socra_server.domain.sentences import SentenceSplitter
from socra_server.domain.speakable import SpokenPaths, speakable_text
from socra_server.ports import AgentBackend, AgentConversation
from socra_server.socra_tools import CallbackToolbox

logger = logging.getLogger(__name__)

FolderPicker = Callable[[], str | None]
PLAYBACK_GRACE_S = 2.0
# A session that does not list its commands this fast is used without them.
COMMANDS_TIMEOUT_S = 10.0
# Sentences already complete are spoken together, up to these lengths (#85 S13, S14). The
# first clip of a reply stays short so speech starts quickly; later clips can be longer
# because they are synthesized while the previous one plays. A single longer sentence still
# goes out whole.
FIRST_CLIP_MAX_CHARS = 120
CLIP_MAX_CHARS = 300
# One request plus two retries for a summary that lacks fields.
SUMMARY_ATTEMPTS = 3
NEEDS_CLAUDE_CODE = (
    "Sessions in mentor and exam modes need a backend such as Claude Code; this one runs in agent mode."
)


MAX_REPLAY_SAY_CHARS = 600
# Timeline entries kept for a page that connects later (a reload or a second tab).
HISTORY_LIMIT = 500


def _replay_say(raw: Any, original: str) -> tuple[str, list[str]]:
    """The new explanation for a replayed step, or the problem as a ``say: message`` line."""
    if not isinstance(raw, str) or not raw.strip():
        return "", ["say: say is required: your new short explanation of this step, aimed at what the user got wrong"]
    say = raw.strip()
    if len(say) > MAX_REPLAY_SAY_CHARS:
        return "", [f"say: say holds at most {MAX_REPLAY_SAY_CHARS} characters, got {len(say)}; make it shorter"]
    if say.casefold() == original.strip().casefold():
        return "", ["say: that is the step's original narration; explain it differently, aimed at the user's mistake"]
    return say, []


class AgentApp:
    def __init__(
        self,
        *,
        channel: Any,
        registry: BackendRegistry,
        loader: Any,
        folder_picker: FolderPicker,
        transcripts: Any = None,
        decks: DeckSession | None = None,
    ) -> None:
        self.channel = channel
        self.registry = registry
        self.loader = loader
        self._folder_picker = folder_picker
        self._transcripts = transcripts
        self._conversation: AgentConversation | None = None
        self._backend: AgentBackend | None = None
        # What the page needs to resync after a reconnect; None without a conversation.
        self._session: dict[str, str] | None = None
        # What the page timeline shows, entry by entry, so a reloaded or second page gets it back.
        self._history: list[dict[str, str]] = []
        # Mode switching: what Socra records for the handoff, and the switch in flight.
        self._facts = SessionFacts()
        self._turns: list[Turn] = []
        self._transcript: Any = None
        self._previous_transcript: Any = None
        # The Anki deck exam of the exam mode; it survives mode switches, not a new session.
        self._decks = decks if decks is not None else DeckSession()
        self._toolbox = CallbackToolbox(
            switch=self._tool_switch, record=self._tool_record, search=self._tool_search,
            play=self._tool_present, clear=self._tool_clear,
            point=self._tool_point, show=self._tool_show, replay=self._tool_replay,
            decks=self._decks, mode=lambda: self._session["mode"] if self._session else None,
        )
        self._switch_request: str | None = None
        # A scene that ended and is still on the page, waiting for the agent to clear it, and the
        # index of the step whose state the page shows.
        self._scene_on_screen: tuple[Scene, int] | None = None
        # Every object's state on the page: the shown step's, or what the latest show_result left.
        self._screen_state: dict[str, dict] | None = None
        # What the user said while a switch ran; the session that comes out of it answers it.
        self._switch_turns: list[str] = []
        self.switch_task: asyncio.Task | None = None
        self._pending: dict[str, asyncio.Future[bool]] = {}
        self._start_task: asyncio.Task | None = None
        # What the open session accepts as /commands; the page lists them and speech names them.
        self._commands: list[CommandOption] = []
        self._commands_task: asyncio.Task | None = None
        self._start_generation = 0
        self._queued_turn: str | None = None
        # Live transcript: the utterance being spoken, the newest partial audio waiting for the
        # model, and the task decoding partials one at a time.
        self._utterance = 0
        self._pending_partial: bytes | None = None
        self._partial_task: asyncio.Task | None = None
        self._playback_done = asyncio.Event()
        self.turn_task: asyncio.Task | None = None
        self.acknowledged_clips = 0
        # The reply being spoken sentence by sentence; None between turns.
        self._speech: _ReplySpeech | None = None
        self._state_name = "idle"
        # Clips of an abandoned turn (interrupt, restart, shutdown) the page has not
        # reported yet; their late playback_done must not count toward the next turn.
        # Only the connected page can pay this debt, so a disconnect clears it.
        self._ack_debt = 0
        # Narrated scenes the mentor or exam agent plays with the present tool.
        self.walkthrough = WalkthroughRunner(
            synthesize=lambda text: self.loader.tts.synthesize(text),
            wav_duration=get_wav_duration,
            send=self.channel.send,
            set_state=self._state,
            is_connected=lambda: self.channel.is_connected,
        )

    # ------------------------------------------------------------------ #
    # Page -> server                                                       #
    # ------------------------------------------------------------------ #

    async def handle_hello(self) -> None:
        await self._send_hello()
        if self._session is not None and self._history:
            await self.channel.send({"type": "agent_history", "entries": list(self._history)})
        if self._session is not None and self._commands:
            await self._send_commands()
        for message in self.walkthrough.snapshot():
            await self.channel.send(message)

    async def _send_hello(self) -> None:
        # Every backend is offered; one without modes (Pi) runs plain agent sessions only.
        infos = await self.registry.describe()
        default = self.registry.default_selection()
        await self.channel.send({
            "type": "agent_backends",
            "backends": [
                {
                    "id": info.id,
                    "label": info.label,
                    "models": [{"id": m.id, "label": m.label} for m in info.models],
                    "status": {"state": info.status.state, "message": info.status.message},
                    "supports_modes": info.supports_modes,
                }
                for info in infos
            ],
            "default": (
                {"backend": default.backend, "model": default.model} if default else None
            ),
            "session": self._session,
        })

    async def handle_pick_folder(self) -> None:
        path = await asyncio.to_thread(self._folder_picker)
        await self.channel.send({"type": "agent_folder", "path": path or None})

    async def handle_start(
        self, backend_id: str, model: str, cwd: str, mode: str = DEFAULT_MODE
    ) -> None:
        folder = Path(cwd)
        if not folder.is_dir():
            await self._error(f"Folder not found: {cwd}")
            return
        try:
            backend = self.registry.resolve(AgentSelection(backend_id, model))
            get_mode(mode)
        except (UnknownSelection, UnknownMode) as exc:
            await self._error(str(exc))
            return
        if mode != "agent" and not backend.supports_modes:
            await self._error(NEEDS_CLAUDE_CODE)
            return
        await self._cancel_switch()
        await self._cancel_turn()
        await self._cancel_start()
        await self._close_conversation()
        self._backend = backend
        self._facts = SessionFacts()
        self._decks.reset()
        self._turns = []
        self._previous_transcript = None
        self._transcript = self._transcripts.start(folder) if self._transcripts else None
        self._session = {"backend": backend_id, "model": model, "cwd": str(folder), "mode": mode}
        self._history = []
        await self.channel.send({"type": "agent_started", **self._session})
        self._commands = []  # the page forgets the old list on agent_started
        await self._state("idle")
        self._start_generation += 1
        generation = self._start_generation
        self._start_task = asyncio.create_task(
            self._open_start(backend, backend_id, model, folder, generation, mode),
            name="agent-start",
        )
        # Let the owned task begin without waiting for backend.open to finish.
        await asyncio.sleep(0)

    async def handle_turn_text(self, text: str) -> None:
        if not text.strip():
            return
        self._record("user", text)
        if self.walkthrough.active:
            await self._route_scene_speech(text)
            return
        if self._switching:
            self._switch_turns.append(text)
            return
        if await self._can_take_turn():
            if self._conversation is None and self._startup_pending:
                self._queued_turn = text
                await self._state("thinking")
            elif self._conversation is None:
                await self._error("Choose a folder and start a session first.")
            else:
                self._start_turn(text)

    def _stt_terms(self) -> list[str] | None:
        """Project-specific words to bias recognition: the open folder's name."""
        if not self._session:
            return None
        name = Path(self._session["cwd"]).name
        return [name] if name else None

    def _hears_partials(self) -> bool:
        """Whether the final of this utterance would be transcribed; partials ask silently."""
        if self._turn_running or self._queued_turn is not None:
            return False
        return (self.walkthrough.active or self._switching or self._conversation is not None
                or self._startup_pending)

    async def handle_turn_audio_partial(self, b64_data: str) -> None:
        """Audio of the utterance so far. Only the newest one waits for the model, and nothing
        here ever reaches the page as an error: the final decode is the one that counts."""
        if not self._hears_partials():
            return
        try:
            self._pending_partial = base64.b64decode(b64_data, validate=True)
        except (binascii.Error, ValueError):
            return
        if self._partial_task is None or self._partial_task.done():
            self._partial_task = asyncio.create_task(self._decode_partials())

    async def _decode_partials(self) -> None:
        while self._pending_partial is not None:
            wav_bytes, self._pending_partial = self._pending_partial, None
            utterance = self._utterance
            try:
                await self.loader.ready()
                text = await asyncio.to_thread(
                    self.loader.stt.transcribe_partial, wav_bytes, self._stt_terms()
                )
            except Exception as exc:
                logger.warning("Live transcript decode failed: %s", exc)
                continue
            # The final may have started while the model was busy; it is never overtaken.
            if text and utterance == self._utterance:
                await self.channel.send({"type": "transcript", "text": text, "final": False})

    async def handle_turn_audio(self, b64_data: str, review: bool = False) -> None:
        """A spoken turn. With ``review`` the text goes back to the page as a draft the user
        sends themselves; scene steering and speech during a switch are never drafts."""
        # The utterance is over: no partial of it may be decoded or shown from here on.
        self._utterance += 1
        self._pending_partial = None
        scene_playing = self.walkthrough.active
        if not scene_playing and not self._switching and not await self._can_take_turn():
            return
        starting = self._conversation is None
        try:
            wav_bytes = base64.b64decode(b64_data, validate=True)
        except (binascii.Error, ValueError):
            await self._error("Could not read the recorded audio.")
            await self._state("listening")
            return
        try:
            await self.loader.ready()
            text = await asyncio.to_thread(
                self.loader.stt.transcribe_with_glossary, wav_bytes, self._stt_terms()
            )
        except Exception as exc:
            logger.error("Agent turn transcription failed: %s", exc)
            await self._error("Could not transcribe the audio. Please try again.")
            await self._state("listening")
            return
        await asyncio.to_thread(save_turn_audio, wav_bytes, text or "")
        if not text or not is_valid_answer(text):
            await self.channel.send({"type": "notice", "text": "Didn't catch that. Please say it again."})
            await self._state("listening")
            return
        if scene_playing:
            await self._send_final_transcript(text)
            await self._route_scene_speech(text)
            return
        if self._switching:
            await self._send_final_transcript(text)
            self._switch_turns.append(text)
            return
        if self._turn_running or self._queued_turn is not None:
            await self.channel.send({
                "type": "notice", "text": "Wait for the current reply or interrupt it.",
            })
            return
        # "barra tdd ..." becomes "/tdd ..." when the open session has a command of that name.
        text = spoken_command(text, [c.name for c in self._commands])
        if review:
            # The text is Whisper's, as heard; the user edits it and sends it with Enter.
            await self.channel.send({"type": "transcript_draft", "text": text})
            await self._state("listening")
            return
        await self._send_final_transcript(text)
        if self._conversation is None and starting and self._startup_pending:
            self._queued_turn = text
            await self._state("thinking")
        elif self._conversation is None:
            await self._error("The session is not ready. Please start it again.")
        elif self._conversation is not None:
            self._start_turn(text)

    async def handle_permission_response(self, request_id: str, allow: Any) -> None:
        future = self._pending.get(request_id)
        if future is not None and not future.done():
            future.set_result(allow is True)

    async def handle_interrupt(self) -> None:
        if self._switching:
            logger.info("Mode switch: cancelled by an interrupt")
            conversation = self._conversation
            await self._cancel_switch()
            if conversation is not None:
                try:
                    await conversation.interrupt()
                except Exception as exc:
                    logger.warning("Interrupting the mode switch failed: %s", exc)
            await self.channel.send({"type": "notice", "text": "Mode switch cancelled."})
            await self._switch_failed()
            return
        if self._start_task is not None and not self._start_task.done():
            await self._cancel_start()
            await self._close_conversation()
            await self.handle_hello()
            await self._state("idle")
            return
        if self.walkthrough.active:
            self.walkthrough.command("stop")
        if self._conversation is not None and self._turn_running:
            # Whatever is still being synthesized or queued must never sound.
            self._abandon_speech()
            await self._conversation.interrupt()

    def handle_playback_done(self, seq: int | None = None) -> None:
        """A clip finished on the page; scene steps carry a sequence number, replies do not."""
        if seq is not None:
            self.walkthrough.handle_playback_done(seq)
            return
        if self._ack_debt > 0:
            self._ack_debt -= 1
            return
        self.acknowledged_clips += 1
        self._playback_done.set()
        if self._speech is not None:
            self._speech.acknowledged()

    async def handle_walkthrough_control(self, action: object) -> None:
        """A scene control pressed on the page."""
        if action in ("pause", "resume", "repeat", "back", "next", "stop"):
            self.walkthrough.command(action)  # type: ignore[arg-type]

    async def handle_disconnect(self) -> None:
        # A partial still decoding belongs to the page that left, never to the next one.
        self._utterance += 1
        self._pending_partial = None
        self.walkthrough.abort()
        self._scene_on_screen = None
        self._screen_state = None
        # The page that owed those acknowledgements is gone; a new page starts clean.
        self._ack_debt = 0
        self._playback_done.set()  # wake a wait for clips nobody can play any more
        # Nobody is left to answer: every open request becomes a denial.
        for future in self._pending.values():
            if not future.done():
                future.set_result(False)
        self._switch_request = None

    async def shutdown(self) -> None:
        await self.handle_disconnect()
        if self._partial_task is not None and not self._partial_task.done():
            self._partial_task.cancel()
            await asyncio.gather(self._partial_task, return_exceptions=True)
        await self._cancel_switch()
        await self._cancel_start()
        await self._cancel_turn()
        await self._close_conversation()

    # ------------------------------------------------------------------ #
    # Turns                                                                #
    # ------------------------------------------------------------------ #

    @property
    def _turn_running(self) -> bool:
        return self.turn_task is not None and not self.turn_task.done()

    @property
    def _switching(self) -> bool:
        return self.switch_task is not None and not self.switch_task.done()

    @property
    def _startup_pending(self) -> bool:
        return self._start_task is not None and not self._start_task.done()

    async def _can_take_turn(self) -> bool:
        if self._switching:
            await self.channel.send({
                "type": "notice", "text": "Wait for the mode switch to finish.",
            })
            return False
        starting = self._startup_pending
        if self._conversation is None and not starting:
            await self._error("Choose a folder and start a session first.")
            return False
        if self._turn_running or self._queued_turn is not None:
            await self.channel.send({
                "type": "notice", "text": "Wait for the current reply or interrupt it.",
            })
            return False
        return True

    async def _open_conversation(self, backend, model: str, folder: Path, mode_id: str):
        if not backend.supports_modes:
            # A plain agent session (Pi): no Socra instructions or tools, only the agent itself.
            return await backend.open(model, folder, self._decide_permission)
        return await backend.open(
            model, folder, self._decide_permission,
            mode=get_mode(mode_id), toolbox=self._toolbox,
        )

    async def _open_start(
        self, backend, backend_id: str, model: str, folder: Path, generation: int,
        mode_id: str = DEFAULT_MODE,
    ) -> None:
        try:
            conversation = await self._open_conversation(backend, model, folder, mode_id)
        except asyncio.CancelledError:
            return
        except Exception as exc:
            if generation != self._start_generation:
                return
            logger.error("Could not start %s: %s", backend_id, exc)
            self._session = None
            self._queued_turn = None
            await self._error(f"Could not start {backend.label}: {exc}")
            await self.handle_hello()
            await self._state("idle")
            return
        if generation != self._start_generation:
            try:
                await conversation.close()
            except Exception as exc:
                logger.warning("Closing a stale agent conversation failed: %s", exc)
            return
        self._conversation = conversation
        self._commands_task = asyncio.create_task(
            self._load_commands(conversation, generation), name="agent-commands"
        )
        queued_turn, self._queued_turn = self._queued_turn, None
        if queued_turn is not None:
            self._start_turn(queued_turn)
        else:
            await self._state("listening")

    async def _load_commands(self, conversation: AgentConversation, generation: int) -> None:
        """List the session's /commands for the page; a failure leaves the list empty."""
        try:
            listed = await asyncio.wait_for(conversation.commands(), COMMANDS_TIMEOUT_S)
        except asyncio.CancelledError:
            raise
        except Exception as exc:
            logger.warning("Could not list the session's commands: %s", exc)
            listed = []
        if generation != self._start_generation:
            return
        self._commands = list(listed)
        await self._send_commands()

    async def _send_commands(self) -> None:
        await self.channel.send({
            "type": "agent_commands",
            "commands": [
                {"name": c.name, "description": c.description, "hint": c.hint}
                for c in self._commands
            ],
        })

    async def _cancel_start(self) -> None:
        self._start_generation += 1
        self._queued_turn = None
        task, self._commands_task = self._commands_task, None
        if task is not None and not task.done():
            task.cancel()
        task, self._start_task = self._start_task, None
        if task is not None and not task.done():
            task.cancel()

    def _start_turn(self, text: str, *, hidden: bool = False) -> None:
        self.turn_task = asyncio.create_task(
            self._run_turn(text, hidden=hidden), name="agent-turn"
        )

    async def _cancel_turn(self) -> None:
        """Stop a running turn before its conversation goes away."""
        task = self.turn_task
        if task is None or task.done():
            return
        self._abandon_speech()
        if self._conversation is not None:
            try:
                await self._conversation.interrupt()
            except Exception as exc:
                logger.warning("Interrupting the agent turn failed: %s", exc)
        task.cancel()
        await asyncio.gather(task, return_exceptions=True)

    def _abandon_speech(self) -> None:
        """Stop the reply being spoken; the page still owes an ack for each clip it received."""
        speech = self._speech
        if speech is None or speech.cancelled:
            return  # already abandoned: its debt was taken then
        self._ack_debt += speech.unacknowledged()
        speech.cancel()

    async def _run_turn(self, text: str, *, hidden: bool = False) -> None:
        """Run one turn; a hidden turn (the handoff seed) is not recorded as a user turn."""
        conversation = self._conversation
        assert conversation is not None
        await self._state("thinking")
        if not hidden and self._transcript is not None:
            self._transcript.append("user", text)
        speech = self._speech = _ReplySpeech(self)
        try:
            async for event in conversation.send(text):
                if isinstance(event, TextChunk):
                    speech.feed(event.text)
                elif isinstance(event, TextDelta):
                    self._record("text", event.text)
                    await self.channel.send({"type": "agent_text", "text": event.text})
                    if event.spoken:
                        # The block is complete: its last sentence must not run into the next block.
                        speech.flush()
                    else:
                        speech.feed(event.text)
                elif isinstance(event, ToolActivity):
                    self._facts.record_tool(event)
                    # Words before a tool call sound now, not after the tool finishes.
                    speech.flush()
                    self._record("tool", event.summary, tool=event.tool)
                    await self.channel.send({
                        "type": "agent_tool", "tool": event.tool, "summary": event.summary,
                    })
                elif isinstance(event, ReplyDone):
                    if self._transcript is not None:
                        self._transcript.append("agent", event.text)
                    if not hidden:
                        self._turns.append(Turn(text, event.text))
                    await self._send_reply(event.text)
                    if not speech.fed:
                        speech.feed(event.text)
                    speech.flush()
                    await speech.finish()
                elif isinstance(event, AgentError):
                    await self._error(event.message)
        except Exception as exc:
            logger.exception("Agent turn failed")
            await self._error(f"The agent turn failed: {exc}")
        finally:
            speech.cancel()
            if self._speech is speech:
                self._speech = None
            # A switch waiting for this reply goes on with its summary: still busy.
            await self._state("thinking" if self._switching else "listening")

    async def _decide_permission(self, request: PermissionRequest) -> bool:
        if not self.channel.is_connected:
            return False
        future: asyncio.Future[bool] = asyncio.get_running_loop().create_future()
        self._pending[request.request_id] = future
        try:
            await self.channel.send({
                "type": "permission_request",
                "id": request.request_id,
                "tool": request.tool,
                "title": request.title,
                "detail": request.detail,
            })
            allowed = await future
            self._facts.record_permission(request.tool, request.title, allowed)
            return allowed
        except asyncio.CancelledError:
            # The turn was interrupted or restarted: take the prompt off the page.
            await self.channel.send({"type": "permission_closed", "id": request.request_id})
            raise
        finally:
            self._pending.pop(request.request_id, None)

    # ------------------------------------------------------------------ #
    # Mode switching                                                       #
    # ------------------------------------------------------------------ #

    async def handle_switch_mode(self, target: str) -> None:
        """The user picked a mode in the selector: switch at once."""
        if await self._switch_problem(target):
            return
        self.switch_task = asyncio.create_task(self._run_switch(target), name="agent-switch")
        await asyncio.sleep(0)

    async def handle_mode_switch_response(self, target: str, allow: Any) -> None:
        """The user answered the on-screen confirmation of a voice-requested switch."""
        if self._switch_request != target:
            logger.info(
                "Mode switch to %s: answer ignored (pending request: %s)",
                target, self._switch_request,
            )
            return
        self._switch_request = None
        if allow is not True:
            logger.info("Mode switch to %s: the user declined", target)
            await self.channel.send({"type": "mode_switch_closed", "mode": target})
            return
        logger.info("Mode switch to %s: the user accepted", target)
        await self.handle_switch_mode(target)

    async def _switch_problem(self, target: str) -> str | None:
        """Report why a switch cannot start (to the page), or None when it can."""
        problem = await self._find_switch_problem(target)
        if problem is not None:
            logger.info("Mode switch to %s: not started (%s)", target, problem)
        return problem

    async def _find_switch_problem(self, target: str) -> str | None:
        try:
            mode = get_mode(target)
        except UnknownMode as exc:
            await self._error(str(exc))
            return str(exc)
        if self._conversation is None and self._startup_pending:
            text = "Wait for the session to start, then switch modes."
            await self.channel.send({"type": "notice", "text": text})
            return text
        if self._backend is None or self._conversation is None or self._session is None:
            await self._error("Choose a folder and start a session first.")
            return "no session"
        if not self._backend.supports_modes:
            await self._error(NEEDS_CLAUDE_CODE)
            return NEEDS_CLAUDE_CODE
        if target == self._session["mode"]:
            text = f"Already in {mode.label} mode."
            await self.channel.send({"type": "notice", "text": text})
            return text
        if self._switching:
            text = "A mode switch is already running."
            await self.channel.send({"type": "notice", "text": text})
            return text
        return None

    async def _run_switch(self, target: str) -> None:
        assert self._session is not None and self._backend is not None
        mode = get_mode(target)
        session = self._session
        loop = asyncio.get_running_loop()
        started = loop.time()

        def step(text: str) -> None:
            logger.info(
                "Mode switch to %s: %s after %.1f s", target, text, loop.time() - started
            )

        logger.info("Mode switch to %s: started (%s -> %s)", target, session["mode"], target)
        await self.channel.send({"type": "agent_switching", "mode": target})
        await self._state("thinking")
        # A voice request can arrive while the agent is still answering: let it finish.
        running = self.turn_task
        if running is not None and not running.done():
            step("waiting for the running reply")
            await asyncio.wait({running})
            step("the running reply finished")
        old = self._conversation
        assert old is not None
        summary = await self._request_summary(old, target)
        if summary is None:
            step("no valid summary, staying in the current mode")
            await self._error(
                f"Could not switch to {mode.label} mode: the agent did not produce a "
                "valid summary. You stay in the current mode."
            )
            await self._switch_failed()
            return
        step("summary ready")
        step(f"opening the {target} session")
        try:
            new = await self._open_conversation(
                self._backend, session["model"], Path(session["cwd"]), target
            )
        except Exception as exc:
            logger.error("Could not start %s mode: %s", target, exc)
            await self._error(
                f"Could not start {mode.label} mode: {exc}. You stay in the current mode."
            )
            await self._switch_failed()
            return
        step(f"{target} session open")
        # The new session is up: adopt it first, so a failure to close the old one
        # can never leave the app without a conversation.
        self._conversation = new
        self._session = {**session, "mode": target}
        self._previous_transcript = self._transcript
        self._transcript = self._transcripts.start(session["cwd"]) if self._transcripts else None
        self._record("handoff", f"Context condensed · {get_mode(target).label}")
        await self.channel.send({"type": "agent_mode_changed", **self._session})
        if CLEAR_SCENE not in get_mode(target).tools:
            # The new mode cannot clear a finished scene itself, so it would stay on screen.
            await self._tool_clear()
        try:
            await old.close()
        except Exception as exc:
            logger.warning("Closing the previous agent session failed: %s", exc)
        # Read only now: the user can keep talking until the new session takes over.
        pending, self._switch_turns = self._switch_turns, []
        if self._transcript is not None:
            for text in pending:
                self._transcript.append("user", text)
        seed = render_seed(mode, self._facts, summary, last_turns(self._turns), pending)
        self._start_turn(seed, hidden=True)
        step("seed turn started")

    async def _request_summary(
        self, conversation: AgentConversation, target: str
    ) -> HandoffSummary | None:
        prompt = SUMMARY_PROMPT
        for attempt in range(1, SUMMARY_ATTEMPTS + 1):
            logger.info("Mode switch to %s: summary attempt %d", target, attempt)
            reply = await self._silent_turn(conversation, prompt)
            if reply is None:
                logger.info("Mode switch to %s: summary attempt %d failed", target, attempt)
                prompt = SUMMARY_PROMPT
                continue
            try:
                return parse_summary(reply)
            except InvalidSummary as exc:
                logger.info(
                    "Mode switch to %s: summary attempt %d invalid (missing: %s)",
                    target, attempt, ", ".join(exc.missing),
                )
                prompt = retry_prompt(exc.missing)
        return None

    async def _silent_turn(self, conversation: AgentConversation, prompt: str) -> str | None:
        """Run a turn nobody sees or hears; the reply text, or None when it failed."""
        reply: str | None = None
        try:
            async for event in conversation.send(prompt):
                if isinstance(event, ToolActivity):
                    self._facts.record_tool(event)
                elif isinstance(event, ReplyDone):
                    reply = event.text
                elif isinstance(event, AgentError):
                    logger.warning("Handoff summary turn failed: %s", event.message)
                    return None
        except Exception as exc:
            logger.warning("Handoff summary turn raised: %s", exc)
            return None
        return reply

    async def _switch_failed(self) -> None:
        mode = self._session["mode"] if self._session else DEFAULT_MODE
        await self.channel.send({"type": "mode_switch_failed", "mode": mode})
        # The old session is still open: it answers what the user said meanwhile.
        pending, self._switch_turns = self._switch_turns, []
        if pending and self._conversation is not None:
            self._start_turn("\n".join(pending))
        else:
            await self._state("listening")

    async def _cancel_switch(self) -> None:
        self._switch_request = None
        self._switch_turns = []
        task, self.switch_task = self.switch_task, None
        if task is not None and not task.done():
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)

    # The Socra tools the agent can call (see socra_tools).

    async def _tool_switch(self, target: str) -> str:
        try:
            mode = get_mode(target)
        except UnknownMode:
            return "Use agent, mentor or exam."
        if self._session is not None and target == self._session["mode"]:
            return f"Already in {mode.label} mode."
        if self._switching:
            return "A mode switch is already running."
        if self._switch_request and self._switch_request != target:
            await self.channel.send({"type": "mode_switch_closed", "mode": self._switch_request})
        self._switch_request = target
        logger.info("Mode switch to %s: asked the user to confirm", target)
        await self.channel.send({
            "type": "mode_switch_request", "mode": target, "label": mode.label,
        })
        return (
            f"Asked the user to confirm switching to {mode.label} mode. Tell them you asked "
            "and wait; the switch happens only if they accept."
        )

    async def _tool_record(self, question: str, verdict: str, note: str) -> str:
        self._facts.record_exam_result(question, verdict, note)
        return "Recorded."

    async def _tool_present(self, scene: Any) -> str:
        parsed, errors = parse_scene(scene)
        if parsed is None:
            return json.dumps({"status": "invalid", "errors": errors})
        if not self.channel.is_connected:
            return json.dumps({"status": "page_disconnected"})
        if self.walkthrough.active:
            return json.dumps({"status": "busy"})
        await self.loader.ready()
        if self._speech is not None:
            # The scene must not cut or interleave with the words said just before it.
            self._speech.flush()
            await self._speech.settle()
            if self._speech is None or self._speech.cancelled:
                # Interrupted while waiting: end it as main does when stopped at step 1.
                return json.dumps({"status": "stopped", "step": 1, "total": len(parsed.steps)})
            if not self.channel.is_connected:
                return json.dumps({"status": "page_disconnected"})
        self._scene_on_screen = None
        self._screen_state = None
        result = await self.walkthrough.run(parsed)
        if result.get("status") == "completed":
            self._scene_on_screen = (parsed, len(parsed.steps) - 1)
        elif result.get("status") in ("stopped", "error"):
            # The page keeps the step it stopped at.
            self._scene_on_screen = (parsed, min(max(result.get("step", 1) - 1, 0), len(parsed.steps) - 1))
        # The agent's turn goes on after the scene.
        await self._state("thinking" if self._turn_running else "listening")
        return json.dumps(result)

    def _reply_releases_scene(self, text: str) -> bool:
        """Whether this reply replaces the scene on screen: code on an ended scene (the page's rule)."""
        return bool(self._scene_on_screen) and not self.walkthrough.active and "```" in text

    async def _send_reply(self, text: str) -> None:
        # The page turns the text block that carried this reply into the reply itself.
        if self._history and self._history[-1]["kind"] == "text" and self._history[-1]["text"] == text:
            self._history[-1] = {"kind": "reply", "text": text}
        else:
            self._record("reply", text)
        await self.channel.send({"type": "agent_reply", "text": text})
        if self._reply_releases_scene(text):
            # The page drops the scene by itself on this reply; forget it as clear_scene does.
            self._scene_on_screen = None
            self._screen_state = None

    async def _tool_clear(self) -> str:
        if self.walkthrough.active or not self._scene_on_screen or not self.channel.is_connected:
            return "No finished scene is on screen."
        self._scene_on_screen = None
        self._screen_state = None
        await self.channel.send({"type": "walkthrough_cleared"})
        return "Scene cleared."

    async def _tool_point(self, targets: Any) -> str:
        if self.walkthrough.active or not self._scene_on_screen or not self.channel.is_connected:
            return "No finished scene is on screen."
        scene, index = self._scene_on_screen
        valid, errors = validate_targets(scene, index, targets, self._screen_state)
        if errors:
            return "\n".join(errors)
        await self.channel.send({"type": "walkthrough_point", "targets": valid})
        return "Highlighted on screen." if valid else "Highlight removed."

    async def _tool_show(self, args: Any) -> str:
        if self.walkthrough.active or not self._scene_on_screen or not self.channel.is_connected:
            return "No finished scene is on screen."
        scene, index = self._scene_on_screen
        states = self._screen_state if self._screen_state is not None else scene.state_at(index)
        result, errors = predict(scene, states, args)
        if result is None:
            return "\n".join(errors)
        self._screen_state = states | {result.object: result.state}
        await self.channel.send({"type": "walkthrough_result", "object": result.object, "state": result.state})
        return result.outcome

    async def _tool_replay(self, args: Any) -> str:
        if self.walkthrough.active or not self._scene_on_screen or not self.channel.is_connected:
            return "No finished scene is on screen."
        scene, _ = self._scene_on_screen
        args = args if isinstance(args, dict) else {}
        step = args.get("step")
        ids = [s.id for s in scene.steps]
        if step not in ids:
            return f"step: {step!r} is not a step of the scene on screen (steps: {', '.join(ids)})"
        index = ids.index(step)
        say, errors = _replay_say(args.get("say"), scene.steps[index].say)
        raw_targets = args.get("targets")
        targets: list[dict] = []
        if raw_targets is not None:
            targets, target_errors = validate_targets(scene, index, raw_targets, scene.state_at(index))
            errors += target_errors
        if errors:
            return "\n".join(errors)
        await self.loader.ready()
        self._scene_on_screen = (scene, index)
        self._screen_state = None
        result = await self.walkthrough.replay(scene, index, say, targets)
        await self._state("thinking" if self._turn_running else "listening")
        status = result.get("status")
        if status == "completed":
            return f"Replay of step {step!r} completed; the scene stays on screen on that step."
        if status == "stopped":
            return f"Replay of step {step!r} was stopped by the user; the scene stays on screen."
        if status == "page_disconnected":
            return "The page went away during the replay."
        return f"Replay of step {step!r} failed: {result.get('message') or status}."

    async def _route_scene_speech(self, text: str) -> None:
        """While a scene plays, what the user says or types steers it instead of starting a turn."""
        command = parse_command(text)
        if command is not None:
            self.walkthrough.command(command)
            return
        await self.channel.send({
            "type": "notice",
            "text": "Say or type repeat, back, next, continue or stop.",
        })
        if self.walkthrough.paused:
            await self._state("listening")

    async def _tool_search(self, query: str, limit: int) -> list[Any]:
        if self._previous_transcript is None:
            return []
        return await asyncio.to_thread(self._previous_transcript.search, query, limit)

    # ------------------------------------------------------------------ #
    # Helpers                                                              #
    # ------------------------------------------------------------------ #

    async def _close_conversation(self) -> None:
        conversation, self._conversation = self._conversation, None
        self._session = None
        if conversation is not None:
            try:
                await conversation.close()
            except Exception as exc:
                logger.warning("Closing the agent conversation failed: %s", exc)

    async def _state(self, state: str) -> None:
        self._state_name = state
        await self.channel.send({"type": "state", "state": state})

    async def _send_final_transcript(self, text: str) -> None:
        self._record("user", text)
        await self.channel.send({"type": "transcript", "text": text, "final": True})

    def _record(self, kind: str, text: str, *, tool: str | None = None) -> None:
        """Remember a timeline entry for a page that connects later; the oldest ones fall away."""
        entry = {"kind": kind, "text": text}
        if tool is not None:
            entry["tool"] = tool
        self._history.append(entry)
        del self._history[:-HISTORY_LIMIT]

    async def _error(self, message: str) -> None:
        self._record("error", message)
        await self.channel.send({"type": "agent_error", "message": message})


class _ReplySpeech:
    """Speaks one agent reply sentence by sentence while it streams.

    ``feed`` and ``flush`` only queue text; a worker synthesizes the pieces in
    order and sends each clip as soon as it is ready, so the page can queue them
    back to back. ``finish`` returns once the page has played every clip.
    """

    def __init__(self, app: AgentApp) -> None:
        self._app = app
        self._splitter = SentenceSplitter()
        self._paths = SpokenPaths()  # file names this reply has spoken, to tell clashes apart
        self._queue: asyncio.Queue[tuple[str, str] | None] = asyncio.Queue()
        self._worker: asyncio.Task | None = None
        self._base_acks = app.acknowledged_clips
        self._sent = 0
        self._outstanding = 0  # pieces queued or being synthesized, not yet sent or skipped
        self._progress = asyncio.Event()
        self._play_end = 0.0
        self._cancelled = False
        self._closed = False
        self._failures = 0
        self._notices: set[asyncio.Task] = set()
        self.fed = False

    def feed(self, text: str) -> None:
        if self._cancelled or self._closed:
            return
        self.fed = True
        self._enqueue(self._splitter.feed(text))

    def flush(self) -> None:
        """Release the unfinished sentence (a tool call started or the reply ended)."""
        if self._cancelled or self._closed:
            return
        self._enqueue(self._splitter.flush())

    @property
    def cancelled(self) -> bool:
        return self._cancelled

    def unacknowledged(self) -> int:
        """Clips already sent that the page has not reported as played."""
        return max(0, self._sent - (self._app.acknowledged_clips - self._base_acks))

    def cancel(self) -> None:
        """Drop pending synthesis and every later clip; wake any waiter."""
        self._cancelled = True
        if self._worker is not None and not self._worker.done():
            self._worker.cancel()
        while not self._queue.empty():
            self._queue.get_nowait()
        self._outstanding = 0
        self._progress.set()
        self._app._playback_done.set()

    async def settle(self) -> None:
        """Wait until everything queued so far has been sent and played."""
        await self._wait_for_sent()
        await self._wait_for_playback()

    async def finish(self) -> None:
        """Wait until the worker has sent every clip and the page has played them."""
        self._closed = True
        if self._worker is not None:
            self._queue.put_nowait(None)
            await asyncio.gather(self._worker, return_exceptions=True)
        await self._wait_for_playback()
        if self._failures and not self._cancelled:
            await self._app._error("Part of the reply could not be spoken.")

    def acknowledged(self) -> None:
        """The page played a clip: with nothing left to say, the agent is working again."""
        if self._cancelled or self._closed or self._outstanding or self.unacknowledged():
            return
        task = asyncio.get_running_loop().create_task(self._back_to_thinking())
        self._notices.add(task)
        task.add_done_callback(self._notices.discard)

    async def _back_to_thinking(self) -> None:
        if (
            self._app._speech is self and not self._cancelled and not self._closed
            and not self._outstanding and not self.unacknowledged()
            and self._app._state_name == "speaking"
        ):
            await self._app._state("thinking")

    def _enqueue(self, pieces: list[str]) -> None:
        for piece in pieces:
            spoken = speakable_text(piece, self._paths)
            if not spoken:
                continue
            self._outstanding += 1
            self._queue.put_nowait((spoken, piece))
            if self._worker is None:
                self._worker = asyncio.create_task(self._run(), name="agent-speech")

    def _settled_one(self) -> None:
        if self._outstanding > 0:
            self._outstanding -= 1
        self._progress.set()

    def _fail(self, exc: Exception) -> None:
        logger.error("Speaking part of the agent reply failed: %s", exc)
        self._failures += 1

    async def _run(self) -> None:
        app = self._app
        ready = True
        try:
            await app.loader.ready()
        except asyncio.CancelledError:
            raise
        except Exception as exc:
            self._fail(exc)
            ready = False
        done = False
        held: list[tuple[str, str]] = []  # (speakable, source) pieces taken from the queue, not yet spoken
        while held or not done:
            if not held:
                first = await self._queue.get()
                if first is None:
                    break
                held.append(first)
            while not done and not self._queue.empty():
                nxt = self._queue.get_nowait()
                if nxt is None:
                    done = True
                else:
                    held.append(nxt)
            pieces = self._next_clip(held)
            spoken = " ".join(p[0] for p in pieces)
            # One piece per line: a list item keeps its number at a line start, where the
            # page can tell it apart from text (it draws list numbers as markers).
            source = "\n".join(p[1] for p in pieces)
            try:
                if not ready:
                    continue
                wav = await asyncio.to_thread(app.loader.tts.synthesize, spoken)
                if self._cancelled:
                    return
                if not app.channel.is_connected:
                    continue  # nobody receives it, so nobody will report it as played
                if app._state_name != "speaking":
                    await app._state("speaking")
                self._sent += 1
                loop = asyncio.get_running_loop()
                self._play_end = max(loop.time(), self._play_end) + get_wav_duration(wav)
                await app.channel.send({
                    "type": "tts_audio", "format": "wav",
                    "data": base64.b64encode(wav).decode(),
                    "text": source,
                })
            except asyncio.CancelledError:
                raise
            except Exception as exc:
                self._fail(exc)  # skip this sentence, keep speaking the next ones
            finally:
                for _ in pieces:
                    self._settled_one()

    def _next_clip(self, held: list[tuple[str, str]]) -> list[tuple[str, str]]:
        """Take the pieces for the next clip: complete sentences together, up to a length.

        Short replies come out as one clip (#85 S13), but a long reply that arrived at once
        still starts with a short clip instead of waiting for all of it (S14).
        """
        limit = FIRST_CLIP_MAX_CHARS if self._sent == 0 else CLIP_MAX_CHARS
        pieces = [held.pop(0)]
        size = len(pieces[0][0])
        while held and size + 1 + len(held[0][0]) <= limit:
            size += 1 + len(held[0][0])
            pieces.append(held.pop(0))
        return pieces

    async def _wait_for_sent(self) -> None:
        while not self._cancelled and self._outstanding:
            self._progress.clear()
            if not self._outstanding:
                break
            await self._progress.wait()

    async def _wait_for_playback(self) -> None:
        app = self._app
        loop = asyncio.get_running_loop()
        while (
            not self._cancelled and app.channel.is_connected
            and app.acknowledged_clips - self._base_acks < self._sent
        ):
            app._playback_done.clear()
            if self._cancelled or app.acknowledged_clips - self._base_acks >= self._sent:
                break
            remaining = max(0.0, self._play_end - loop.time()) + PLAYBACK_GRACE_S
            try:
                await asyncio.wait_for(app._playback_done.wait(), timeout=remaining)
            except TimeoutError:
                logger.warning("Agent reply playback wait timed out")
                return
