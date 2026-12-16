"""Application service: ties ExamSession + ports + PageChannel together.

This module is the coordination layer between the MCP tools and the WebSocket
page.  It holds no I/O of its own — the WebSocket server registers the page
connection here, and the MCP tools call the public methods.
"""
from __future__ import annotations

import asyncio
import base64
import io
import json
import logging
import wave
from collections.abc import Callable
from pathlib import Path
from typing import TYPE_CHECKING

from socra_server.domain.options import match_option, parse_options
from socra_server.domain.session import ExamSession
from socra_server.domain.scene import Scene, parse_scene, scene_from_walkthrough
from socra_server.domain.walkthrough import parse_command, parse_walkthrough
from socra_server.walkthrough import WalkthroughRunner
from socra_server.adapters.piper_tts import PiperTTS
from socra_server.adapters.whisper_stt import WhisperSTT, is_valid_answer
from socra_server.adapters.browser import launch_page
from socra_server.entrypoints.http_server import PAGE_URL, WEB_DIST

if TYPE_CHECKING:
    import websockets
    from socra_server.adapters.preferences_file import PreferencesFile

logger = logging.getLogger(__name__)
OPEN_PAGE_TIMEOUT_S = 15.0
PAGE_UNAVAILABLE = "exam page servers failed to start; see the socra-server log"


def get_wav_duration(wav_bytes: bytes) -> float:
    """Calculate the duration of a WAV byte string in seconds."""
    try:
        with wave.open(io.BytesIO(wav_bytes), "rb") as wf:
            frames = wf.getnframes()
            rate = wf.getframerate()
            return frames / float(rate) if rate > 0 else 0.0
    except Exception:
        return 0.0


# ---------------------------------------------------------------------------
# PageChannel
# ---------------------------------------------------------------------------

class PageChannel:
    """One-at-a-time WebSocket channel to the exam page.

    A new connection replaces the old one (brief calls only).
    Thread-safe: ``set_connection`` may be called from the websocket handler
    (asyncio) while MCP tools await ``send``.
    """

    def __init__(self) -> None:
        self._ws: "websockets.ServerConnection | None" = None
        self._loop: asyncio.AbstractEventLoop | None = None
        self._connected = asyncio.Event()

    def set_connection(
        self,
        ws: "websockets.ServerConnection | None",
        loop: asyncio.AbstractEventLoop,
    ) -> None:
        self._ws = ws
        self._loop = loop
        if ws is None:
            self._connected.clear()
        else:
            self._connected.set()

    @property
    def is_connected(self) -> bool:
        return self._ws is not None

    async def wait_connected(self) -> None:
        """Wait without polling until a page registers its WebSocket."""
        while not self.is_connected:
            await self._connected.wait()

    async def send(self, message: dict) -> None:
        """Send a JSON message to the page.  No-op if no page is connected."""
        ws = self._ws
        if ws is None:
            return
        try:
            await ws.send(json.dumps(message))
        except Exception as exc:
            logger.error("PageChannel.send failed: %s", exc)
            if self._ws is ws:
                self._ws = None
                self._connected.clear()


# ---------------------------------------------------------------------------
# Model loader
# ---------------------------------------------------------------------------

class ModelLoader:
    """Loads Piper + Whisper models in a background thread.

    MCP tools call ``await ready()`` to block until loading is done.
    """

    def __init__(self, *, preferences: PreferencesFile | None = None) -> None:
        self.preferences = preferences
        self.tts = PiperTTS(preferences=preferences)
        self.stt = WhisperSTT()
        self._event = asyncio.Event()
        self._loaded = False
        self._task: asyncio.Task | None = None
        self._loop: asyncio.AbstractEventLoop | None = None
        self._error: Exception | None = None
        self._lock: asyncio.Lock | None = None

    def start(self) -> None:
        """Start loading without blocking the MCP transport."""
        if self._task is None or self._task.done():
            if self._loop is None:
                try:
                    self._loop = asyncio.get_running_loop()
                except RuntimeError:
                    pass
            self._error = None
            self._event.clear()
            self._task = asyncio.create_task(asyncio.to_thread(self._load), name="model-loader")

    def _load(self) -> None:
        try:
            if not getattr(self.tts, "_loaded", False):
                logger.debug("Loading Piper TTS…")
                self.tts.load()
            self.stt.set_base_terms(self.tts.glossary_terms)
            if getattr(self.stt, "_transcriber", None) is None:
                logger.debug("Loading Whisper STT…")
                self.stt.load()
                warm_up = getattr(self.stt, "warm_up", None)
                if warm_up is not None:
                    warm_up()
            self._loaded = True
            self._error = None
        except Exception as exc:
            self._error = exc
            self._loaded = False
            logger.error("Model loading failed: %s", exc)
        finally:
            # Signal from the background thread: schedule set() on the event loop
            loop = self._loop
            if loop is not None and not loop.is_closed():
                loop.call_soon_threadsafe(self._event.set)

    async def ready(self) -> None:
        """Await until models are loaded (or failed). Retries if an earlier load failed."""
        if self._loaded:
            return

        if self._loop is None:
            self._loop = asyncio.get_running_loop()

        if self._lock is None:
            self._lock = asyncio.Lock()

        async with self._lock:
            if self._loaded:
                return
            if self._task is None or self._task.done():
                self._error = None
                self._event.clear()
                self._task = asyncio.create_task(
                    asyncio.to_thread(self._load), name="model-loader"
                )
            task = self._task

        await task
        if self._error is not None:
            raise RuntimeError(f"Model loading failed: {self._error}") from self._error

    def attach_loop(self, loop: asyncio.AbstractEventLoop) -> None:
        self._loop = loop


# ---------------------------------------------------------------------------
# Application service
# ---------------------------------------------------------------------------

def question_message(session: ExamSession) -> dict:
    """The ``question`` page message for the session's current question."""
    message: dict = {"type": "question", "id": session.question_id}
    if session.question_numbered:
        message["index"] = session.question_index
        message["total"] = session.question_total
    message["text"] = session.question_text
    if session.question_code is not None:
        message["code"] = session.question_code
    if session.question_options:
        message["options"] = list(session.question_options)
        if session.question_multiple:
            message["multiple"] = True
    if session.has_answer_for(session.question_index):
        # A reloaded page must not offer live buttons for a question already answered
        message["answered"] = True
        if session.pending_choice:
            message["choice"] = list(session.pending_choice)
    return message


class ExamApp:
    """Central application service used by both entrypoints."""

    def __init__(
        self,
        channel: PageChannel,
        loader: ModelLoader,
        *,
        web_dist: Path = WEB_DIST,
        launcher: Callable[[str], None] = launch_page,
    ) -> None:
        self.web_dist = web_dist
        self._launcher = launcher
        # Where this process serves its page, set from the ports actually bound;
        # None when its servers could not start, so no other Socra's page is offered.
        self.page_url: str | None = PAGE_URL
        self._finished = False
        self.channel = channel
        self.channel.app = self  # type: ignore[attr-defined]
        self.loader = loader
        self.session = ExamSession()
        # Event set when a final answer arrives; cleared at ask() / reanswer
        self._answer_event: asyncio.Event = asyncio.Event()
        self._answer_generation = 0
        # Answer-matching index for questions the host did not number
        self._unnumbered_index = 0
        self._glossary: list[str] | None = None
        self._stt_lock = asyncio.Lock()
        self._playback_done_event: asyncio.Event = asyncio.Event()
        self.walkthrough = WalkthroughRunner(
            synthesize=lambda text: self.loader.tts.synthesize(text),
            wav_duration=get_wav_duration,
            send=self.channel.send,
            set_state=self._send_state,
            is_connected=lambda: self.channel.is_connected,
        )

    # ------------------------------------------------------------------ #
    # Helpers                                                              #
    # ------------------------------------------------------------------ #

    async def _send_state(self, state: str) -> None:
        self.session.set_turn_state(state)  # type: ignore[arg-type]
        await self.channel.send({"type": "state", "state": state})

    async def _send_tts(self, text: str) -> None:
        """Synthesize text and push tts_audio to the page."""
        wav = await asyncio.to_thread(self.loader.tts.synthesize, text)
        b64 = base64.b64encode(wav).decode()
        await self.channel.send({"type": "tts_audio", "format": "wav", "data": b64})

    def handle_playback_done(self, seq: int | None = None) -> None:
        """Page reported that a tts_audio clip finished playing (or failed).

        Walkthrough clips carry a ``seq`` so a clip the user cut short cannot
        complete the step that follows it.
        """
        if seq is not None:
            self.walkthrough.handle_playback_done(seq)
        else:
            self._playback_done_event.set()

    async def _send_tts_and_wait(self, text: str) -> None:
        """Synthesize text, push tts_audio to page, and wait for playback_done (timeout = duration + 2s)."""
        wav = await asyncio.to_thread(self.loader.tts.synthesize, text)
        duration = get_wav_duration(wav)
        timeout_s = duration + 2.0
        self._playback_done_event.clear()
        b64 = base64.b64encode(wav).decode()
        await self.channel.send({"type": "tts_audio", "format": "wav", "data": b64})
        try:
            await asyncio.wait_for(self._playback_done_event.wait(), timeout=timeout_s)
        except asyncio.TimeoutError:
            logger.warning("TTS playback wait timed out after %.2f s (duration=%.2f s)", timeout_s, duration)

    # ------------------------------------------------------------------ #
    # MCP tool implementations                                            #
    # ------------------------------------------------------------------ #

    def _no_client(self) -> dict:
        if self.page_url is None:
            return {"status": "no_client", "error": PAGE_UNAVAILABLE}
        result = {"status": "no_client", "url": self.page_url}
        if not (self.web_dist / "index.html").is_file():
            result["hint"] = "run pnpm -C web build"
        return result

    async def open_page(self) -> dict:
        """Open the visible page if needed and wait at most 15 seconds in total.

        Answers at once, opening no window, when the page has not been built.
        """
        if self.channel.is_connected:
            return {"status": "connected"}
        if self.page_url is None:
            return self._no_client()
        if not (self.web_dist / "index.html").is_file():
            # Without a build the window would only show a 404 and could never connect.
            return self._no_client()
        try:
            async with asyncio.timeout(OPEN_PAGE_TIMEOUT_S):
                try:
                    await asyncio.to_thread(self._launcher, self.page_url)
                except Exception:
                    logger.exception("Unable to launch exam page; open %s manually", self.page_url)
                await self.channel.wait_connected()
        except TimeoutError:
            return self._no_client()
        return {"status": "connected"}

    async def say(self, text: str) -> dict:
        """Say text: send state speaking + tts_audio, wait for playback_done."""
        if not self.channel.is_connected:
            return self._no_client()
        await self.loader.ready()
        await self._send_state("speaking")
        await self._send_tts_and_wait(text)
        return {"status": "ok"}

    async def ask(
        self,
        question: str,
        index: int | None = None,
        total: int | None = None,
        glossary: list[str] | None = None,
        code: str | None = None,
        options: list[str] | None = None,
        multiple: bool = False,
    ) -> dict:
        """Show optional code but synthesize only the spoken question text.

        Without ``index`` the question is unnumbered: the page shows no counter
        and an internal running index keeps answer matching working.  Invalid
        ``options`` (or ``multiple`` without options) are reported back and
        nothing is shown or spoken.
        """
        clean_options, errors = parse_options(options, multiple)
        if (index is None) != (total is None):
            errors.append({
                "field": "index" if index is None else "total",
                "message": "index and total must be given together",
            })
        if errors:
            return {"status": "invalid", "errors": errors}
        if not self.channel.is_connected:
            return self._no_client()
        await self.loader.ready()

        numbered = index is not None
        if index is None:
            self._unnumbered_index += 1
            index = self._unnumbered_index
        total = total or 0
        self._finished = False
        self.session.set_question(
            index, total, question, code=code,
            numbered=numbered, options=clean_options, multiple=multiple,
        )
        self._answer_generation += 1
        self._glossary = list(glossary) if glossary else None
        self._answer_event.clear()

        message = question_message(self.session)
        await self.channel.send(message)
        await self._send_state("speaking")
        await self._send_tts_and_wait(question)
        await self._send_state("listening")
        return {"status": "asked"}

    async def explain(self, code: str, language: str = "", steps: list[dict] | None = None) -> dict:
        """Speak ``steps`` one by one while the page highlights each step's lines.

        Invalid input is reported back untouched: nothing is shown or spoken.
        """
        walkthrough, errors = parse_walkthrough(code, language, steps)
        if walkthrough is None:
            return {"status": "invalid", "errors": errors}
        return await self._play(scene_from_walkthrough(walkthrough))

    async def present(self, scene: object) -> dict:
        """Play a narrated scene: each step is spoken while the page shows its visual state.

        Invalid input is reported back untouched: nothing is shown or spoken.
        """
        parsed, errors = parse_scene(scene)
        if parsed is None:
            return {"status": "invalid", "errors": errors}
        return await self._play(parsed)

    async def _play(self, scene: Scene) -> dict:
        if not self.channel.is_connected:
            return self._no_client()
        if self.walkthrough.active:
            return {"status": "busy"}
        await self.loader.ready()
        self._finished = False
        return await self.walkthrough.run(scene)

    async def finish(self, summary: str | None = None) -> dict:
        """Optionally speak a summary, then show the question-less end screen."""
        if not self.channel.is_connected:
            return self._no_client()
        self._finished = True
        self._answer_generation += 1
        self.session.clear_answer()
        self._answer_event.clear()
        if summary:
            await self.loader.ready()
            await self._send_state("speaking")
            await self._send_tts(summary)
        await self._send_state("idle")
        await self.channel.send({"type": "finished"})
        return {"status": "finished"}

    async def get_answer(self, wait_s: float = 20) -> dict:
        """Wait up to wait_s seconds for a final answer.

        If no page is connected, wait for one within the same wait_s window
        before returning no_client.
        """
        # Clamp to [1, 25]
        wait_s = max(1.0, min(25.0, float(wait_s)))
        loop = asyncio.get_running_loop()
        deadline = loop.time() + wait_s

        if not self.channel.is_connected:
            remaining = deadline - loop.time()
            if remaining <= 0:
                return self._no_client()
            try:
                await asyncio.wait_for(self.channel.wait_connected(), timeout=remaining)
            except asyncio.TimeoutError:
                return self._no_client()

        # Fast path: answer already present
        idx = self.session.question_index
        if self.session.has_answer_for(idx):
            return await self._answered(idx)

        remaining = deadline - loop.time()
        if remaining <= 0:
            return {"status": "listening"}

        # Wait for the event
        try:
            await asyncio.wait_for(self._answer_event.wait(), timeout=remaining)
        except asyncio.TimeoutError:
            return {"status": "listening"}

        if self.session.has_answer_for(idx):
            return await self._answered(idx)

        return {"status": "listening"}

    async def _answered(self, idx: int) -> dict:
        result: dict = {"status": "answered", "index": idx, "text": self.session.pending_answer}
        if self.session.pending_choice:
            result["choice"] = list(self.session.pending_choice)
        await self._send_state("thinking")
        return result

    # ------------------------------------------------------------------ #
    # Page → server message handlers                                       #
    # ------------------------------------------------------------------ #

    async def handle_walkthrough_control(self, action: object) -> None:
        """A walkthrough control pressed on the page."""
        if action in ("pause", "resume", "repeat", "back", "next", "stop"):
            self.walkthrough.command(action)  # type: ignore[arg-type]

    def handle_page_gone(self) -> None:
        """The page connection ended: a walkthrough has nobody left to talk to."""
        self.walkthrough.abort()

    async def _route_walkthrough_speech(self, text: str) -> None:
        """While a walkthrough runs, what the user says or types is a command, not an answer."""
        command = parse_command(text)
        if command is not None:
            self.walkthrough.command(command)
            return
        await self.channel.send({
            "type": "notice",
            "text": "Say repeat, back, next, continue or stop.",
        })
        if self.walkthrough.paused:
            await self._send_state("listening")

    async def handle_answer_audio(self, b64_data: str, glossary: list[str] | None = None) -> None:
        """Transcribe incoming WAV, store as pending answer, push transcript to page."""
        if self._finished:
            return
        generation = self._answer_generation
        page = self.channel._ws
        glossary = self._glossary if glossary is None else glossary
        wav_bytes = base64.b64decode(b64_data, validate=True)
        await self.loader.ready()
        async with self._stt_lock:
            if generation != self._answer_generation or page is not self.channel._ws:
                return
            text = await asyncio.to_thread(
                self.loader.stt.transcribe_with_glossary, wav_bytes, glossary
            )
        if generation != self._answer_generation or page is not self.channel._ws:
            return
        if text and self.walkthrough.active:
            await self._route_walkthrough_speech(text)
            return
        if not text or not is_valid_answer(text):
            await self.channel.send({
                "type": "notice",
                "text": "Didn't catch that. Please answer again.",
            })
            await self._send_state("listening")
            return
        self.session.store_answer(text, choice=self._spoken_choice(text))
        await self.channel.send({"type": "transcript", "text": text, "final": True})
        self._answer_event.set()

    def _spoken_choice(self, text: str) -> list[str] | None:
        """The option a spoken or typed answer unambiguously names; never for multi-select."""
        session = self.session
        if not session.question_options or session.question_multiple:
            return None
        match = match_option(text, session.question_options)
        return [match] if match is not None else None

    async def handle_answer_text(self, text: str) -> None:
        """Store a typed answer as the final answer, exactly as typed."""
        text = text.strip()
        if self._finished or not text:
            return
        if self.walkthrough.active:
            await self._route_walkthrough_speech(text)
            return
        self.session.store_answer(text, choice=self._spoken_choice(text))
        await self.channel.send({"type": "transcript", "text": text, "final": True})
        self._answer_event.set()

    async def handle_answer_choice(self, choice: object, question_id: object = None) -> None:
        """Store options picked on the page; anything that is not a valid pick is ignored.

        The page echoes the id of the question it showed, so a click that was
        meant for an earlier question never answers a later one.  A question
        that already has an answer ignores clicks until a reanswer clears it.
        """
        session = self.session
        if self._finished or self.walkthrough.active or not session.question_options:
            return
        if type(question_id) is not int or question_id != session.question_id:
            logger.warning("answer_choice for a different question (id %r) ignored", question_id)
            return
        if session.has_answer_for(session.question_index):
            logger.warning("answer_choice ignored: the question already has an answer")
            return
        if not isinstance(choice, list) or not choice or not all(isinstance(c, str) for c in choice):
            logger.warning("Malformed answer_choice (expected a list of option texts)")
            return
        picked = set(choice)
        if len(picked) != len(choice) or not picked <= set(session.question_options):
            logger.warning("answer_choice names something that is not an option: %r", choice)
            return
        if len(picked) > 1 and not session.question_multiple:
            logger.warning("answer_choice picks several options for a single-choice question")
            return
        ordered = [o for o in session.question_options if o in picked]
        text = ", ".join(ordered)
        self._answer_generation += 1  # a click wins over a transcription still in flight
        session.store_answer(text, choice=ordered)
        await self.channel.send({"type": "transcript", "text": text, "final": True})
        self._answer_event.set()

    async def handle_reanswer(self) -> None:
        """Discard pending answer and move back to listening."""
        if self._finished:
            return
        self._answer_generation += 1
        self.session.clear_answer()
        self._answer_event.clear()
        await self._send_state("listening")

    async def handle_mode(self, mode: str) -> None:
        """Store mode (informational)."""
        if mode in ("auto", "push-to-talk"):
            self.session.set_mode(mode)  # type: ignore[arg-type]
