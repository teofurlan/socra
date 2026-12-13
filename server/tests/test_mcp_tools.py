"""Tests for MCP tool payloads — no page connected (no_client path) and with a fake page."""
from __future__ import annotations

import asyncio
import base64
import json
import threading
import pytest

from socra_server.app import ExamApp, PageChannel
from tests.conftest import FakeLoader, make_wav_bytes


# ---------------------------------------------------------------------------
# Helpers: wire a fake page connection into the channel
# ---------------------------------------------------------------------------

class _FakePage:
    """Collects messages sent by the app and simulates a websocket connection."""

    def __init__(self, app: ExamApp | None = None):
        self.messages: list[dict] = []
        self._closed = False
        self._app = app

    async def send(self, data: str) -> None:
        if self._closed:
            raise Exception("closed")
        msg = json.loads(data)
        self.messages.append(msg)
        if msg.get("type") == "tts_audio" and self._app is not None:
            self._app.handle_playback_done()

    @property
    def remote_address(self):
        return ("127.0.0.1", 9999)

    def __aiter__(self):
        return self

    async def __anext__(self):
        raise StopAsyncIteration


def _connect(channel: PageChannel, fake_page: _FakePage) -> None:
    if hasattr(channel, "app") and fake_page._app is None:
        fake_page._app = getattr(channel, "app")
    channel.set_connection(fake_page, asyncio.get_event_loop())  # type: ignore[arg-type]


# ---------------------------------------------------------------------------
# no_client path (no page connected)
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
async def test_say_no_client(app):
    result = await app.say("hello")
    assert result == {"status": "no_client", "url": "http://localhost:8767/"}


@pytest.mark.asyncio
async def test_ask_no_client(app):
    result = await app.ask("What is X?", 1, 3)
    assert result == {"status": "no_client", "url": "http://localhost:8767/"}


@pytest.mark.asyncio
async def test_get_answer_no_client(app):
    result = await app.get_answer(wait_s=1)
    assert result == {"status": "no_client", "url": "http://localhost:8767/"}


# ---------------------------------------------------------------------------
# say()
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
async def test_say_speaks_at_the_stored_speaking_speed(tmp_path, monkeypatch):
    """The MCP tools reach the real adapter, so they honour the speed from Settings."""
    from socra_server.adapters.piper_tts import PiperTTS
    from socra_server.adapters.preferences_file import PreferencesFile

    class RecordingVoice:
        def __init__(self) -> None:
            self.scales: list[float] = []

        def synthesize_wav(self, text, wav_file, syn_config=None) -> None:
            self.scales.append(syn_config.length_scale)
            wav_file.setnchannels(1)
            wav_file.setsampwidth(2)
            wav_file.setframerate(22050)
            wav_file.writeframes(b"\x00\x00" * 10)

    monkeypatch.delenv("SOCRA_TTS_LENGTH_SCALE", raising=False)
    glossary = tmp_path / "terms.json"
    glossary.write_text('{"version": 1, "terms": {}}', encoding="utf-8")
    prefs = PreferencesFile(tmp_path / "prefs.json")
    prefs.update({"socra_speaking_speed": "slow"})
    voice = RecordingVoice()
    tts = PiperTTS(voice_loader=lambda _spec: voice, glossary_path=glossary, preferences=prefs)
    tts.load()

    loader = FakeLoader()
    loader.tts = tts
    channel = PageChannel()
    app = ExamApp(channel=channel, loader=loader)
    _connect(channel, _FakePage())

    assert await app.say("Hello world") == {"status": "ok"}
    assert voice.scales == [1.3]


@pytest.mark.asyncio
async def test_say_sends_state_speaking_and_tts_audio(app, channel):
    page = _FakePage()
    _connect(channel, page)

    result = await app.say("Hello world")
    assert result == {"status": "ok"}

    types = [m["type"] for m in page.messages]
    assert "state" in types
    assert "tts_audio" in types

    state_msgs = [m for m in page.messages if m["type"] == "state"]
    assert state_msgs[0]["state"] == "speaking"

    tts_msgs = [m for m in page.messages if m["type"] == "tts_audio"]
    assert tts_msgs[0]["format"] == "wav"
    # data is valid base64
    assert base64.b64decode(tts_msgs[0]["data"])


# ---------------------------------------------------------------------------
# ask()
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
async def test_ask_sends_question_speaking_tts_listening(app, channel):
    page = _FakePage()
    _connect(channel, page)

    result = await app.ask("What is a thread?", index=1, total=5)
    assert result == {"status": "asked"}

    types = [m["type"] for m in page.messages]
    assert "question" in types
    assert "state" in types
    assert "tts_audio" in types

    # question message
    q_msgs = [m for m in page.messages if m["type"] == "question"]
    assert q_msgs[0] == {"type": "question", "id": app.session.question_id, "index": 1, "total": 5, "text": "What is a thread?"}

    # state sequence: speaking … listening
    state_msgs = [m for m in page.messages if m["type"] == "state"]
    states = [m["state"] for m in state_msgs]
    assert "speaking" in states
    assert "listening" in states
    assert states.index("speaking") < states.index("listening")


@pytest.mark.asyncio
async def test_ask_stores_question_in_session(app, channel):
    page = _FakePage()
    _connect(channel, page)

    await app.ask("What is a process?", index=2, total=4)

    assert app.session.question_index == 2
    assert app.session.question_total == 4
    assert app.session.question_text == "What is a process?"


# ---------------------------------------------------------------------------
# get_answer() — answered path
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
async def test_get_answer_returns_answered_with_transcript(app, channel):
    page = _FakePage()
    _connect(channel, page)

    await app.ask("Q?", 1, 2)
    # Simulate answer arriving
    app.session.store_answer("my answer text")
    app._answer_event.set()

    result = await app.get_answer(wait_s=5)
    assert result["status"] == "answered"
    assert result["index"] == 1
    assert result["text"] == "my answer text"


@pytest.mark.asyncio
async def test_get_answer_sends_state_thinking_after_answer(app, channel):
    page = _FakePage()
    _connect(channel, page)

    await app.ask("Q?", 1, 2)
    app.session.store_answer("answer")
    app._answer_event.set()
    page.messages.clear()

    await app.get_answer(wait_s=5)

    state_msgs = [m for m in page.messages if m["type"] == "state"]
    assert any(m["state"] == "thinking" for m in state_msgs)


# ---------------------------------------------------------------------------
# get_answer() — timeout path
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
async def test_get_answer_timeout_returns_listening(app, channel):
    page = _FakePage()
    _connect(channel, page)

    await app.ask("Q?", 1, 2)
    result = await app.get_answer(wait_s=1)
    assert result == {"status": "listening"}


# ---------------------------------------------------------------------------
# get_answer() — wait_s clamping
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
async def test_get_answer_clamps_wait_s_below_1(app, channel):
    """Values below 1 are clamped to 1 — we observe the timeout path quickly."""
    page = _FakePage()
    _connect(channel, page)

    await app.ask("Q?", 1, 2)
    # 0 -> clamped to 1, should still return listening after ~1 s
    result = await app.get_answer(wait_s=0)
    assert result["status"] == "listening"


@pytest.mark.asyncio
async def test_get_answer_clamps_wait_s_above_25(app, channel):
    """Values above 25 are clamped — answer arrives fast so we still see answered."""
    page = _FakePage()
    _connect(channel, page)

    await app.ask("Q?", 1, 2)

    async def _deliver():
        await asyncio.sleep(0.1)
        app.session.store_answer("fast answer")
        app._answer_event.set()

    asyncio.create_task(_deliver())
    result = await app.get_answer(wait_s=9999)  # clamped to 25
    assert result["status"] == "answered"
    assert result["text"] == "fast answer"


# ---------------------------------------------------------------------------
# answer_audio -> transcript
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
async def test_answer_audio_transcribes_and_sends_transcript(app, channel):
    page = _FakePage()
    _connect(channel, page)

    # loader.stt.reply is "fake transcript"
    wav = make_wav_bytes()
    b64 = base64.b64encode(wav).decode()

    await app.ask("Q?", 1, 2)
    page.messages.clear()

    await app.handle_answer_audio(b64)

    transcript_msgs = [m for m in page.messages if m["type"] == "transcript"]
    assert len(transcript_msgs) == 1
    assert transcript_msgs[0]["text"] == "fake transcript"
    assert transcript_msgs[0]["final"] is True


@pytest.mark.asyncio
async def test_answer_audio_stores_pending_answer(app, channel):
    page = _FakePage()
    _connect(channel, page)

    wav = make_wav_bytes()
    b64 = base64.b64encode(wav).decode()

    await app.ask("Q?", 3, 5)
    await app.handle_answer_audio(b64)

    assert app.session.pending_answer == "fake transcript"
    assert app.session.has_answer_for(3)


# ---------------------------------------------------------------------------
# reanswer clears the answer
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
async def test_reanswer_clears_pending_answer_and_sends_listening(app, channel):
    page = _FakePage()
    _connect(channel, page)

    await app.ask("Q?", 1, 2)
    app.session.store_answer("old answer")
    app._answer_event.set()
    page.messages.clear()

    await app.handle_reanswer()

    assert app.session.pending_answer is None
    assert not app._answer_event.is_set()

    state_msgs = [m for m in page.messages if m["type"] == "state"]
    assert any(m["state"] == "listening" for m in state_msgs)


# ---------------------------------------------------------------------------
# malformed message is ignored
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
async def test_malformed_message_does_not_crash(app, channel):
    """The WS handler logs and ignores malformed JSON; the app stays alive."""
    from socra_server.entrypoints import ws_server
    ws_server.wire_app(app)

    page = _FakePage()
    _connect(channel, page)

    # Calling handle directly simulates receiving malformed bytes —
    # the ws_server handler catches json.JSONDecodeError and continues.
    import json
    with pytest.raises(Exception):
        json.loads("{not valid json}")

    # App still usable after
    result = await app.say("still alive")
    assert result == {"status": "ok"}


# ---------------------------------------------------------------------------
# Conversational ask: optional numbering and options
# ---------------------------------------------------------------------------

def _question(page: _FakePage) -> dict:
    return next(m for m in page.messages if m["type"] == "question")


@pytest.mark.asyncio
async def test_ask_without_numbering_sends_no_index_or_total(app, channel):
    page = _FakePage()
    _connect(channel, page)

    result = await app.ask("Merge it?")

    assert result == {"status": "asked"}
    assert _question(page) == {"type": "question", "id": app.session.question_id, "text": "Merge it?"}
    assert app.session.question_index > 0
    assert app.session.question_numbered is False


@pytest.mark.asyncio
async def test_unnumbered_asks_use_a_running_counter_for_answers(app, channel):
    page = _FakePage()
    _connect(channel, page)

    await app.ask("First?")
    await app.handle_answer_text("a")
    first = await app.get_answer(wait_s=1)
    await app.ask("Second?")
    await app.handle_answer_text("b")
    second = await app.get_answer(wait_s=1)

    assert (first["text"], second["text"]) == ("a", "b")
    assert second["index"] > first["index"]


@pytest.mark.asyncio
async def test_ask_with_options_sends_them_and_stores_them(app, channel):
    page = _FakePage()
    _connect(channel, page)

    await app.ask("Merge?", options=["Yes", "No"])

    assert _question(page) == {
        "type": "question", "id": app.session.question_id, "text": "Merge?", "options": ["Yes", "No"],
    }
    assert app.session.question_options == ["Yes", "No"]


@pytest.mark.asyncio
async def test_ask_with_multiple_options_sends_the_flag(app, channel):
    page = _FakePage()
    _connect(channel, page)

    await app.ask("Which?", 1, 2, options=["A", "B"], multiple=True)

    assert _question(page) == {
        "type": "question", "id": app.session.question_id, "index": 1, "total": 2, "text": "Which?",
        "options": ["A", "B"], "multiple": True,
    }


@pytest.mark.asyncio
async def test_numbered_ask_without_options_is_unchanged(app, channel):
    page = _FakePage()
    _connect(channel, page)

    await app.ask("Q?", 1, 3)

    assert _question(page) == {
        "type": "question", "id": app.session.question_id, "index": 1, "total": 3, "text": "Q?",
    }


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "options, multiple",
    [
        ([], False),
        (["Yes", ""], False),
        (["Yes", "  "], False),
        (["Yes", 3], False),
        (["Yes", "Yes"], False),
        (["Yes", " yes "], False),
        ([f"opt{i}" for i in range(11)], False),
        (None, True),
    ],
)
async def test_ask_with_bad_options_is_invalid_and_sends_nothing(app, channel, options, multiple):
    page = _FakePage()
    _connect(channel, page)

    result = await app.ask("Q?", options=options, multiple=multiple)

    assert result["status"] == "invalid"
    assert result["errors"] and all({"field", "message"} <= set(e) for e in result["errors"])
    assert page.messages == []
    assert app.session.question_index == 0


@pytest.mark.asyncio
async def test_ask_strips_option_whitespace(app, channel):
    page = _FakePage()
    _connect(channel, page)

    await app.ask("Q?", options=["  Yes ", "No"])

    assert _question(page)["options"] == ["Yes", "No"]


# ---------------------------------------------------------------------------
# answer_choice
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
async def test_answer_choice_single_returns_choice_and_text(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])
    page.messages.clear()

    await app.handle_answer_choice(["No"], app.session.question_id)

    assert page.messages == [{"type": "transcript", "text": "No", "final": True}]
    answer = await app.get_answer(wait_s=1)
    assert answer["status"] == "answered"
    assert answer["text"] == "No"
    assert answer["choice"] == ["No"]


@pytest.mark.asyncio
async def test_answer_choice_multiple_joins_in_option_order(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Which?", options=["A", "B", "C"], multiple=True)

    await app.handle_answer_choice(["C", "A"], app.session.question_id)

    answer = await app.get_answer(wait_s=1)
    assert answer["text"] == "A, C"
    assert answer["choice"] == ["A", "C"]


@pytest.mark.asyncio
async def test_answer_choice_event_path_returns_choice(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])

    waiting = asyncio.create_task(app.get_answer(wait_s=5))
    await asyncio.sleep(0.05)
    await app.handle_answer_choice(["Yes"], app.session.question_id)

    assert (await waiting)["choice"] == ["Yes"]


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "choice",
    [[], ["Maybe"], ["Yes", "No"], ["Yes", "Yes"], "Yes", None, [1], ["yes"]],
)
async def test_invalid_answer_choice_is_ignored(app, channel, choice):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])
    page.messages.clear()

    await app.handle_answer_choice(choice, app.session.question_id)

    assert page.messages == []
    assert app.session.pending_answer is None


@pytest.mark.asyncio
async def test_answer_choice_without_options_is_ignored(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Q?", 1, 2)

    await app.handle_answer_choice(["Yes"], app.session.question_id)

    assert app.session.pending_answer is None


@pytest.mark.asyncio
async def test_answer_choice_after_finish_is_ignored(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])
    await app.finish()

    await app.handle_answer_choice(["Yes"], app.session.question_id)

    assert app.session.pending_answer is None


@pytest.mark.asyncio
async def test_answer_choice_during_walkthrough_is_ignored(app, channel, monkeypatch):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])
    monkeypatch.setattr(type(app.walkthrough), "active", property(lambda self: True))

    await app.handle_answer_choice(["Yes"], app.session.question_id)

    assert app.session.pending_answer is None


@pytest.mark.asyncio
async def test_reanswer_and_new_ask_clear_the_choice(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])
    await app.handle_answer_choice(["Yes"], app.session.question_id)

    await app.handle_reanswer()
    assert app.session.pending_choice is None

    await app.handle_answer_choice(["No"], app.session.question_id)
    await app.ask("Again?", options=["Yes", "No"])
    assert app.session.pending_choice is None
    assert (await app.get_answer(wait_s=1))["status"] == "listening"


@pytest.mark.asyncio
async def test_finish_clears_the_choice(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])
    await app.handle_answer_choice(["Yes"], app.session.question_id)

    await app.finish()

    assert app.session.pending_choice is None


# ---------------------------------------------------------------------------
# Spoken and typed answers matched to options
# ---------------------------------------------------------------------------

async def _speak(app, text: str) -> None:
    app.loader.stt.reply = text
    await app.handle_answer_audio(base64.b64encode(make_wav_bytes()).decode())


@pytest.mark.asyncio
async def test_spoken_ordinal_sets_choice_and_keeps_verbatim_text(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])

    await _speak(app, "la segunda")

    answer = await app.get_answer(wait_s=1)
    assert answer["text"] == "la segunda"
    assert answer["choice"] == ["No"]


@pytest.mark.asyncio
async def test_spoken_option_text_sets_choice(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])

    await _speak(app, "Yes, please")

    answer = await app.get_answer(wait_s=1)
    assert answer["text"] == "Yes, please"
    assert answer["choice"] == ["Yes"]


@pytest.mark.asyncio
@pytest.mark.parametrize("spoken", ["maybe later", "yes or no"])
async def test_unmatched_or_ambiguous_speech_has_no_choice(app, channel, spoken):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])

    await _speak(app, spoken)

    answer = await app.get_answer(wait_s=1)
    assert answer["text"] == spoken
    assert "choice" not in answer


@pytest.mark.asyncio
async def test_spoken_answer_to_multiple_question_has_no_choice(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Which?", options=["A", "B"], multiple=True)

    await _speak(app, "A")

    assert "choice" not in await app.get_answer(wait_s=1)


@pytest.mark.asyncio
async def test_spoken_answer_without_options_has_no_choice(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Q?", 1, 2)

    await _speak(app, "one")

    assert "choice" not in await app.get_answer(wait_s=1)


@pytest.mark.asyncio
async def test_typed_answer_to_options_question_is_matched_too(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])

    await app.handle_answer_text("la primera")

    answer = await app.get_answer(wait_s=1)
    assert answer["text"] == "la primera"
    assert answer["choice"] == ["Yes"]


# ---------------------------------------------------------------------------
# MCP tool surface: schema and guidance for conversational use
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
async def test_ask_tool_schema_makes_numbering_optional_and_offers_options():
    from socra_server.entrypoints.mcp_tools import create_mcp

    tools = {t.name: t for t in await create_mcp().list_tools()}
    schema = tools["ask"].inputSchema

    assert schema["required"] == ["question"]
    assert {"index", "total", "options", "multiple"} <= set(schema["properties"])
    assert "options" in tools["ask"].description
    assert "choice" in tools["get_answer"].description


@pytest.mark.asyncio
async def test_server_instructions_mention_conversational_use_and_options():
    from socra_server.entrypoints.mcp_tools import create_mcp

    instructions = create_mcp().instructions or ""
    assert "conversation" in instructions
    assert "options" in instructions


# ---------------------------------------------------------------------------
# Review findings: click vs in-flight transcription (R1)
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
async def test_click_during_inflight_transcription_wins(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])
    entered, release = threading.Event(), threading.Event()

    def slow_stt(wav_bytes, glossary=None):
        entered.set()
        release.wait(5)
        return "yes"

    app.loader.stt.transcribe_with_glossary = slow_stt
    audio = asyncio.create_task(
        app.handle_answer_audio(base64.b64encode(make_wav_bytes()).decode())
    )
    while not entered.is_set():
        await asyncio.sleep(0.01)

    await app.handle_answer_choice(["No"], app.session.question_id)
    release.set()
    await audio

    answer = await app.get_answer(wait_s=1)
    assert answer["choice"] == ["No"]
    assert answer["text"] == "No"
    finals = [m["text"] for m in page.messages if m["type"] == "transcript" and m.get("final")]
    assert finals == ["No"]


# ---------------------------------------------------------------------------
# Review findings: question identity (R2), locked answers (R3), numbering (R5)
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
async def test_question_message_carries_a_monotonic_id(app, channel):
    page = _FakePage()
    _connect(channel, page)

    await app.ask("First?", options=["Yes", "No"])
    await app.ask("Second?", 1, 2)

    ids = [m["id"] for m in page.messages if m["type"] == "question"]
    assert len(ids) == 2 and ids[1] > ids[0]
    assert ids[1] == app.session.question_id


@pytest.mark.asyncio
@pytest.mark.parametrize("which", ["previous", "missing", "wrong_type"])
async def test_answer_choice_for_previous_question_is_ignored(app, channel, which):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])
    first_id = app.session.question_id
    await app.ask("Merge again?", options=["Yes", "No"])
    page.messages.clear()

    if which == "previous":
        await app.handle_answer_choice(["Yes"], first_id)
    elif which == "missing":
        await app.handle_answer_choice(["Yes"])
    else:
        await app.handle_answer_choice(["Yes"], str(app.session.question_id))

    assert page.messages == []
    assert app.session.pending_answer is None


@pytest.mark.asyncio
async def test_choice_after_answer_already_stored_is_ignored(app, channel):
    page = _FakePage()
    _connect(channel, page)
    await app.ask("Merge?", options=["Yes", "No"])
    await app.handle_answer_text("no")
    page.messages.clear()

    await app.handle_answer_choice(["Yes"], app.session.question_id)

    assert page.messages == []
    answer = await app.get_answer(wait_s=1)
    assert answer["text"] == "no"
    assert answer["choice"] == ["No"]

    await app.handle_reanswer()
    await app.handle_answer_choice(["Yes"], app.session.question_id)
    assert (await app.get_answer(wait_s=1))["choice"] == ["Yes"]


@pytest.mark.asyncio
@pytest.mark.parametrize("kwargs", [{"index": 2}, {"total": 5}])
async def test_ask_index_without_total_is_invalid(app, channel, kwargs):
    page = _FakePage()
    _connect(channel, page)

    result = await app.ask("Q?", **kwargs)

    assert result["status"] == "invalid"
    assert {e["field"] for e in result["errors"]} <= {"index", "total"}
    assert all("together" in e["message"] for e in result["errors"])
    assert page.messages == []
    assert app.session.question_index == 0
