"""Tests for the voice catalogue and the WS voice protocol."""
from __future__ import annotations

import asyncio
import json

import pytest
import pytest_asyncio
from websockets.asyncio.client import connect
from websockets.asyncio.server import serve

from socra_server.app import ExamApp, PageChannel
from socra_server.domain.voices import (
    DEFAULT_SPEAKING_SPEED_ID,
    DEFAULT_VOICE_ID,
    SPEAKING_SPEED_PREFERENCE_KEY,
    SPEAKING_SPEEDS,
    VOICES,
    SpeakingSpeed,
    Voice,
    get_speaking_speed,
    get_voice,
)
from socra_server.entrypoints import ws_server as ws_mod
from tests.conftest import FakeLoader


# ---------------------------------------------------------------------------
# 1. Domain catalogue tests
# ---------------------------------------------------------------------------

def test_voice_catalogue_structure():
    assert len(VOICES) >= 1
    ids = [v.id for v in VOICES]
    assert len(ids) == len(set(ids)), "Voice ids must be unique"

    assert DEFAULT_VOICE_ID == "libritts_r"
    default_voice = get_voice(DEFAULT_VOICE_ID)
    assert default_voice is not None
    assert default_voice.model == "en/en_US/libritts_r/medium/en_US-libritts_r-medium"
    assert default_voice.speaker == 0
    assert default_voice.length_scale == 1.0
    assert get_voice("daniela") is None  # S2: no Spanish voice is offered
    assert get_voice("ryan") is None  # replaced by libritts_r (CC BY 4.0)

    assert get_voice("nope") is None
    assert get_voice(None) is None
    assert get_voice(123) is None

    # Check that Voice instances are frozen dataclasses
    with pytest.raises(Exception):
        default_voice.id = "new-id"  # type: ignore[misc]


def test_speaking_speed_catalogue_structure():
    assert [s.id for s in SPEAKING_SPEEDS] == ["normal", "relaxed", "slow"]
    assert [s.label for s in SPEAKING_SPEEDS] == ["Normal", "Relaxed", "Slow"]
    assert [s.multiplier for s in SPEAKING_SPEEDS] == [1.0, 1.15, 1.3]
    assert DEFAULT_SPEAKING_SPEED_ID == "normal"
    assert SPEAKING_SPEED_PREFERENCE_KEY == "socra_speaking_speed"

    normal = get_speaking_speed("normal")
    assert isinstance(normal, SpeakingSpeed)
    assert normal.multiplier == 1.0
    assert get_speaking_speed("relaxed").multiplier == 1.15
    assert get_speaking_speed("slow").multiplier == 1.3
    assert get_speaking_speed("fast") is None
    assert get_speaking_speed(None) is None
    assert get_speaking_speed(1.15) is None

    with pytest.raises(Exception):
        normal.multiplier = 2.0  # type: ignore[misc]


# ---------------------------------------------------------------------------
# 2. WebSocket /ws route tests
# ---------------------------------------------------------------------------

@pytest_asyncio.fixture
async def ws_server_bundle():
    channel = PageChannel()
    loader = FakeLoader()
    app = ExamApp(channel=channel, loader=loader)
    ws_mod.wire_app(app)

    started = asyncio.Event()
    url_holder: list[str] = []

    async def _serve():
        async with serve(
            ws_mod._handle,
            "127.0.0.1",
            0,
            process_request=ws_mod._check_path,
        ) as server:
            host, port = server.sockets[0].getsockname()[:2]
            url_holder.append(f"ws://{host}:{port}/ws")
            started.set()
            await asyncio.Future()

    task = asyncio.create_task(_serve())
    await started.wait()
    try:
        yield url_holder[0], loader
    finally:
        task.cancel()
        try:
            await task
        except (asyncio.CancelledError, Exception):
            pass


@pytest.mark.asyncio
async def test_ws_voice_messages(ws_server_bundle):
    url, loader = ws_server_bundle
    async with connect(url) as ws:
        # Discard initial state sent on connect
        await ws.recv()

        # 1. Switch to the default voice
        await ws.send(json.dumps({"type": "voice", "voice": "libritts_r"}))
        raw = await ws.recv()
        reply = json.loads(raw)
        assert reply["type"] == "voices"
        assert reply["current"] == "libritts_r"
        assert len(reply["voices"]) >= 1
        assert reply["voices"] == [{"id": v.id, "label": v.label} for v in VOICES]
        assert loader.tts.voice_id == "libritts_r"

        # 2. Unknown voice keeps current voice
        await ws.send(json.dumps({"type": "voice", "voice": "nope"}))
        raw = await ws.recv()
        reply = json.loads(raw)
        assert reply["type"] == "voices"
        assert reply["current"] == "libritts_r"
        assert loader.tts.voice_id == "libritts_r"

        # 3. Query without voice parameter
        await ws.send(json.dumps({"type": "voice"}))
        raw = await ws.recv()
        reply = json.loads(raw)
        assert reply["type"] == "voices"
        assert reply["current"] == "libritts_r"
        assert loader.tts.voice_id == "libritts_r"


@pytest.mark.asyncio
async def test_ws_stored_voice_that_no_longer_exists_falls_back_to_the_default(ws_server_bundle):  # S2
    url, loader = ws_server_bundle
    async with connect(url) as ws:
        await ws.recv()
        await ws.send(json.dumps({"type": "voice", "voice": "daniela"}))
        reply = json.loads(await ws.recv())
        assert reply["type"] == "voices"
        assert reply["current"] == "libritts_r"
        assert loader.tts.voice_id == "libritts_r"


# ---------------------------------------------------------------------------
# 3. WebSocket /ws/agent route tests
# ---------------------------------------------------------------------------

class _FakeAgentWithLoader:
    def __init__(self, loader: FakeLoader) -> None:
        self.channel = PageChannel()
        self.loader = loader

    async def handle_disconnect(self) -> None:
        pass


@pytest_asyncio.fixture
async def agent_ws_bundle():
    exam = ExamApp(channel=PageChannel(), loader=FakeLoader())
    loader = FakeLoader()
    agent = _FakeAgentWithLoader(loader=loader)
    ws_mod.wire_app(exam)
    ws_mod.wire_agent_app(agent)

    started = asyncio.Event()
    url_holder: list[str] = []

    async def _serve():
        async with serve(
            ws_mod._dispatch,
            "127.0.0.1",
            0,
            process_request=ws_mod._check_path,
        ) as server:
            host, port = server.sockets[0].getsockname()[:2]
            url_holder.append(f"ws://{host}:{port}/ws/agent")
            started.set()
            await asyncio.Future()

    task = asyncio.create_task(_serve())
    await started.wait()
    try:
        yield url_holder[0], loader
    finally:
        task.cancel()
        try:
            await task
        except (asyncio.CancelledError, Exception):
            pass


@pytest.mark.asyncio
async def test_agent_ws_voice_messages(agent_ws_bundle):
    url, loader = agent_ws_bundle
    async with connect(url) as ws:
        # 1. Switch to the default voice
        await ws.send(json.dumps({"type": "voice", "voice": "libritts_r"}))
        raw = await ws.recv()
        reply = json.loads(raw)
        assert reply["type"] == "voices"
        assert reply["current"] == "libritts_r"
        assert len(reply["voices"]) >= 1
        assert reply["voices"] == [{"id": v.id, "label": v.label} for v in VOICES]
        assert loader.tts.voice_id == "libritts_r"

        # 2. Unknown voice keeps current voice
        await ws.send(json.dumps({"type": "voice", "voice": "nope"}))
        raw = await ws.recv()
        reply = json.loads(raw)
        assert reply["type"] == "voices"
        assert reply["current"] == "libritts_r"
        assert loader.tts.voice_id == "libritts_r"

        # 3. Query without voice parameter
        await ws.send(json.dumps({"type": "voice"}))
        raw = await ws.recv()
        reply = json.loads(raw)
        assert reply["type"] == "voices"
        assert reply["current"] == "libritts_r"
        assert loader.tts.voice_id == "libritts_r"


@pytest.mark.asyncio
async def test_ws_speaking_speed_messages(ws_server_bundle):
    url, loader = ws_server_bundle
    async with connect(url) as ws:
        await ws.recv()  # initial state
        assert loader.tts.speaking_speed == "normal"

        # Query without speed parameter keeps current speed and echoes it back
        await ws.send(json.dumps({"type": "speaking_speed"}))
        assert json.loads(await ws.recv()) == {"type": "speaking_speed", "speed": "normal"}

        await ws.send(json.dumps({"type": "speaking_speed", "speed": "relaxed"}))
        assert json.loads(await ws.recv()) == {"type": "speaking_speed", "speed": "relaxed"}
        assert loader.tts.speaking_speed == "relaxed"

        # Invalid and non-string values are ignored and echo the unchanged speed
        for bad in ("nope", None, 123):
            await ws.send(json.dumps({"type": "speaking_speed", "speed": bad}))
            assert json.loads(await ws.recv()) == {"type": "speaking_speed", "speed": "relaxed"}
            assert loader.tts.speaking_speed == "relaxed"

        await ws.send(json.dumps({"type": "speaking_speed", "speed": "slow"}))
        assert json.loads(await ws.recv()) == {"type": "speaking_speed", "speed": "slow"}
        assert loader.tts.speaking_speed == "slow"


@pytest.mark.asyncio
async def test_agent_ws_speaking_speed_messages(agent_ws_bundle):
    url, loader = agent_ws_bundle
    async with connect(url) as ws:
        assert loader.tts.speaking_speed == "normal"

        await ws.send(json.dumps({"type": "speaking_speed"}))
        assert json.loads(await ws.recv()) == {"type": "speaking_speed", "speed": "normal"}

        await ws.send(json.dumps({"type": "speaking_speed", "speed": "slow"}))
        assert json.loads(await ws.recv()) == {"type": "speaking_speed", "speed": "slow"}
        assert loader.tts.speaking_speed == "slow"

        for bad in ("invalid", None, 42):
            await ws.send(json.dumps({"type": "speaking_speed", "speed": bad}))
            assert json.loads(await ws.recv()) == {"type": "speaking_speed", "speed": "slow"}
            assert loader.tts.speaking_speed == "slow"

        await ws.send(json.dumps({"type": "speaking_speed", "speed": "normal"}))
        assert json.loads(await ws.recv()) == {"type": "speaking_speed", "speed": "normal"}
        assert loader.tts.speaking_speed == "normal"


@pytest.mark.asyncio
async def test_ws_speaking_speed_reaches_real_piper_tts(tmp_path, monkeypatch):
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
    app = ExamApp(channel=PageChannel(), loader=loader)
    ws_mod.wire_app(app)

    async with serve(ws_mod._handle, "127.0.0.1", 0, process_request=ws_mod._check_path) as server:
        host, port = server.sockets[0].getsockname()[:2]
        async with connect(f"ws://{host}:{port}/ws") as ws:
            await ws.recv()  # initial state
            # Query-only preserves server's saved speed from preferences.json
            await ws.send(json.dumps({"type": "speaking_speed"}))
            assert json.loads(await ws.recv()) == {"type": "speaking_speed", "speed": "slow"}
            tts.synthesize("first")

            await ws.send(json.dumps({"type": "speaking_speed", "speed": "relaxed"}))
            assert json.loads(await ws.recv()) == {"type": "speaking_speed", "speed": "relaxed"}
            # The server stores the choice itself, so the file never holds a stale speed.
            assert prefs.read()[SPEAKING_SPEED_PREFERENCE_KEY] == "relaxed"
            tts.synthesize("second")
            prefs.update({"socra_theme": "dark"})
            tts.synthesize("third")

    assert voice.scales == [1.3, 1.15, 1.15]


@pytest.mark.asyncio
async def test_ws_speaking_speed_query_reflects_a_change_stored_by_another_process(tmp_path, monkeypatch):
    from socra_server.adapters.piper_tts import PiperTTS
    from socra_server.adapters.preferences_file import PreferencesFile

    glossary = tmp_path / "terms.json"
    glossary.write_text('{"version": 1, "terms": {}}', encoding="utf-8")
    path = tmp_path / "prefs.json"
    prefs = PreferencesFile(path)
    prefs.update({SPEAKING_SPEED_PREFERENCE_KEY: "relaxed"})
    tts = PiperTTS(voice_loader=lambda _spec: object(), glossary_path=glossary, preferences=prefs)
    assert tts.speaking_speed == "relaxed"

    loader = FakeLoader()
    loader.tts = tts
    app = ExamApp(channel=PageChannel(), loader=loader)
    ws_mod.wire_app(app)

    async with serve(ws_mod._handle, "127.0.0.1", 0, process_request=ws_mod._check_path) as server:
        host, port = server.sockets[0].getsockname()[:2]
        async with connect(f"ws://{host}:{port}/ws") as ws:
            await ws.recv()  # initial state
            # Another process stores a new speed; no synthesis has happened since.
            PreferencesFile(path).update({SPEAKING_SPEED_PREFERENCE_KEY: "slow"})
            await ws.send(json.dumps({"type": "speaking_speed"}))
            assert json.loads(await ws.recv()) == {"type": "speaking_speed", "speed": "slow"}


@pytest.mark.asyncio
async def test_agent_ws_speaking_speed_query_refreshes_before_replying(agent_ws_bundle):
    url, loader = agent_ws_bundle
    refreshed: list[bool] = []

    def refresh() -> None:
        refreshed.append(True)
        loader.tts.set_speaking_speed("slow")  # what a changed shared file would do

    loader.tts.refresh_speaking_speed = refresh
    async with connect(url) as ws:
        await ws.send(json.dumps({"type": "speaking_speed"}))
        assert json.loads(await ws.recv()) == {"type": "speaking_speed", "speed": "slow"}
    assert refreshed == [True]
