"""Tests for PiperTTS with a fake voice and phonemizer: no model is downloaded."""
from __future__ import annotations

import json
import wave
from pathlib import Path

import pytest

from socra_server.adapters.piper_tts import PiperTTS
from socra_server.domain.voices import DEFAULT_VOICE_ID, get_voice


class FakePiperVoice:
    def __init__(self) -> None:
        self.calls: list[tuple[str, float]] = []
        self.speakers: list[int | None] = []

    def synthesize_wav(self, text, wav_file, syn_config=None) -> None:
        self.calls.append((text, syn_config.length_scale))
        self.speakers.append(syn_config.speaker_id)
        wav_file.setnchannels(1)
        wav_file.setsampwidth(2)
        wav_file.setframerate(22050)
        wav_file.writeframes(b"\x00\x00" * 10)


@pytest.fixture
def glossary_file(tmp_path):
    path = tmp_path / "terms.json"
    path.write_text(json.dumps({"version": 1, "terms": {"hook": "hook", "API": "A P I"}}), encoding="utf-8")
    return path


@pytest.fixture
def piper(glossary_file):
    loaded: list[str] = []
    voice = FakePiperVoice()

    def load_voice(spec):
        loaded.append(spec.id)
        return voice

    tts = PiperTTS(voice_loader=load_voice, glossary_path=glossary_file)
    tts.fake_voice, tts.loaded = voice, loaded
    return tts


def test_synthesize_before_load_raises(piper):
    with pytest.raises(RuntimeError, match="load"):
        piper.synthesize("hello")


def test_default_voice_is_libritts_r_and_unknown_voices_are_refused(piper):  # S2
    assert piper.voice_id == DEFAULT_VOICE_ID == "libritts_r"
    assert piper.set_voice("nope") is False
    assert piper.set_voice(None) is False
    assert piper.voice_id == "libritts_r"
    assert piper.set_voice("libritts_r") is True


def test_a_stored_voice_that_no_longer_exists_falls_back_to_the_default(piper):  # S2
    assert piper.set_voice("daniela") is False  # the page sends its stored choice; no error
    assert piper.set_voice("ryan") is False
    piper.load()
    piper.synthesize("Hello there")
    assert piper.loaded == ["libritts_r"]
    assert piper.voice_id == "libritts_r"


def test_libritts_r_speaker_0_is_the_only_voice_in_the_catalogue():  # S2
    from socra_server.domain.voices import VOICES

    assert [v.id for v in VOICES] == ["libritts_r"]
    assert VOICES[0].model == "en/en_US/libritts_r/medium/en_US-libritts_r-medium"
    assert VOICES[0].speaker == 0
    assert VOICES[0].length_scale == 1.0


def test_glossary_terms_are_the_keys(piper):
    piper.load()
    assert piper.glossary_terms == ["hook", "API"]


def test_the_multi_speaker_model_speaks_with_speaker_0(piper):  # S2
    piper.load()
    piper.synthesize("Hello there")
    assert piper.fake_voice.speakers == [0]


def test_returns_wav_bytes(piper):
    piper.load()
    wav = piper.synthesize("hello")
    assert wav[:4] == b"RIFF"


def test_english_text_reaches_the_voice_as_plain_text(piper):  # S6
    piper.load()
    piper.synthesize("Review the hook in the API")
    text, _ = piper.fake_voice.calls[0]
    assert text == "Review the hook in the API"
    assert "[[" not in text


def test_glossary_terms_still_prime_whisper_with_socra_last():  # S6
    from socra_server.adapters.whisper_stt import WhisperSTT

    class Voice:
        def synthesize_wav(self, text, wav_file, syn_config=None) -> None:
            pass

    tts = PiperTTS(voice_loader=lambda spec: Voice(), glossary_path=None)
    tts.load()
    assert "README" in tts.glossary_terms
    prompt = WhisperSTT(tts.glossary_terms)._build_prompt(None)
    assert "README" in prompt
    assert prompt.endswith(", Socra")


def test_markdown_is_stripped_and_empty_text_is_silent(piper):
    piper.load()
    piper.synthesize("**hello** `x`")
    assert piper.fake_voice.calls[0][0] == "hello x"
    assert piper.synthesize("```\ncode\n```") == b""
    assert len(piper.fake_voice.calls) == 1


def test_length_scale_defaults_to_catalogue(piper, monkeypatch):
    monkeypatch.delenv("SOCRA_TTS_LENGTH_SCALE", raising=False)
    piper.load()
    piper.synthesize("hello")
    assert piper.fake_voice.calls[0][1] == get_voice("libritts_r").length_scale == 1.0


def test_length_scale_env_override(piper, monkeypatch):
    monkeypatch.setenv("SOCRA_TTS_LENGTH_SCALE", "1.4")
    piper.load()
    piper.synthesize("hello")
    assert piper.fake_voice.calls[0][1] == 1.4


@pytest.mark.parametrize("value", ["fast", "0", "-1", "nan", "inf", "-inf", "   "])
def test_invalid_length_scale_is_ignored(piper, monkeypatch, caplog, value):
    monkeypatch.setenv("SOCRA_TTS_LENGTH_SCALE", value)
    piper.load()
    piper.synthesize("hello")
    assert piper.fake_voice.calls[0][1] == 1.0
    if value.strip():
        assert "SOCRA_TTS_LENGTH_SCALE" in caplog.text


def test_load_fetches_the_current_voice_once(piper):
    piper.load()
    piper.synthesize("one")
    piper.synthesize("two")
    assert piper.loaded == ["libritts_r"]


class LoudPiperVoice(FakePiperVoice):
    def synthesize_wav(self, text, wav_file, syn_config=None) -> None:
        self.calls.append((text, syn_config.length_scale))
        wav_file.setnchannels(1)
        wav_file.setsampwidth(2)
        wav_file.setframerate(22050)
        wav_file.writeframes(b"\x10\x27" * 10)  # sound from the very first sample, like ryan


def test_every_clip_starts_with_a_lead_in_of_silence(glossary_file):  # S11
    """ryan starts speaking in the first 10 ms; the page's output loses that much on wake-up."""
    from socra_server.adapters.piper_tts import LEAD_IN_MS

    tts = PiperTTS(voice_loader=lambda spec: LoudPiperVoice(), glossary_path=glossary_file)
    tts.load()
    import io

    with wave.open(io.BytesIO(tts.synthesize("Hello there")), "rb") as wav:
        assert (wav.getnchannels(), wav.getsampwidth(), wav.getframerate()) == (1, 2, 22050)
        lead = round(22050 * LEAD_IN_MS / 1000)
        frames = wav.readframes(wav.getnframes())
    assert LEAD_IN_MS >= 60  # at least daniela's typical 30-75 ms, which masked the cut
    assert frames[: lead * 2] == b"\x00\x00" * lead
    assert frames[lead * 2 :] == b"\x10\x27" * 10


def test_speaking_speed_scales_length_scale_from_next_sentence(piper, monkeypatch):
    monkeypatch.delenv("SOCRA_TTS_LENGTH_SCALE", raising=False)
    piper.load()
    assert piper.speaking_speed == "normal"

    piper.synthesize("first")
    assert piper.set_speaking_speed("relaxed") is True
    piper.synthesize("second")
    assert piper.set_speaking_speed("slow") is True
    piper.synthesize("third")
    assert piper.set_speaking_speed("normal") is True
    piper.synthesize("fourth")

    assert [scale for _, scale in piper.fake_voice.calls] == [1.0, 1.15, 1.3, 1.0]
    assert piper.loaded == ["libritts_r"]


def test_speaking_speed_scales_proportionally_for_non_unit_voice_length_scale(monkeypatch):
    from socra_server.adapters.piper_tts import _length_scale
    from socra_server.domain.voices import Voice, get_speaking_speed

    monkeypatch.delenv("SOCRA_TTS_LENGTH_SCALE", raising=False)
    daniela = Voice(id="daniela", label="Daniela", model="es/es_AR/daniela/high/es_AR-daniela-high", length_scale=1.2)
    assert _length_scale(daniela, get_speaking_speed("normal")) == 1.2
    assert _length_scale(daniela, get_speaking_speed("relaxed")) == 1.38
    assert _length_scale(daniela, get_speaking_speed("slow")) == 1.56


def test_unknown_speaking_speed_is_ignored(piper, monkeypatch):
    monkeypatch.delenv("SOCRA_TTS_LENGTH_SCALE", raising=False)
    piper.load()
    assert piper.set_speaking_speed("relaxed") is True
    assert piper.set_speaking_speed("turbo") is False
    assert piper.set_speaking_speed(None) is False
    assert piper.set_speaking_speed(1.5) is False
    assert piper.speaking_speed == "relaxed"
    piper.synthesize("hello")
    assert piper.fake_voice.calls[0][1] == 1.15


def test_length_scale_env_override_beats_speaking_speed(piper, monkeypatch):
    monkeypatch.setenv("SOCRA_TTS_LENGTH_SCALE", "1.4")
    piper.load()
    assert piper.set_speaking_speed("slow") is True
    piper.synthesize("hello")
    assert piper.fake_voice.calls[0][1] == 1.4


def test_invalid_length_scale_env_falls_back_to_speaking_speed(piper, monkeypatch, caplog):
    monkeypatch.setenv("SOCRA_TTS_LENGTH_SCALE", "fast")
    piper.load()
    assert piper.set_speaking_speed("slow") is True
    piper.synthesize("hello")
    assert piper.fake_voice.calls[0][1] == 1.3
    assert "SOCRA_TTS_LENGTH_SCALE" in caplog.text


def test_speaking_speed_reads_and_tracks_preferences_file(glossary_file, tmp_path, monkeypatch):
    from socra_server.adapters.preferences_file import PreferencesFile

    monkeypatch.delenv("SOCRA_TTS_LENGTH_SCALE", raising=False)
    prefs = PreferencesFile(tmp_path / "prefs.json")
    prefs.update({"socra_speaking_speed": "relaxed"})

    voice = FakePiperVoice()
    tts = PiperTTS(voice_loader=lambda spec: voice, glossary_path=glossary_file, preferences=prefs)
    tts.load()
    assert tts.speaking_speed == "relaxed"
    tts.synthesize("one")

    # Updating the shared file applies on the next sentence without restarting.
    prefs.update({"socra_speaking_speed": "slow"})
    tts.synthesize("two")

    # Deleting the preference resets to normal.
    prefs.update({"socra_speaking_speed": None})
    tts.synthesize("three")

    # An unrelated preference write does not clobber a WS-set speed when the key is absent.
    tts.set_speaking_speed("relaxed")
    prefs.update({"socra_theme": "dark"})
    tts.synthesize("four")

    # An invalid stored speed falls back safely to normal.
    prefs.update({"socra_speaking_speed": "warp"})
    tts.synthesize("five")

    assert [scale for _, scale in voice.calls] == [1.15, 1.3, 1.0, 1.15, 1.0]


def test_unrelated_preference_write_keeps_a_speed_chosen_here(glossary_file, tmp_path, monkeypatch):
    """Regression: another preference write must not bring back the stale speed still on disk."""
    from socra_server.adapters.preferences_file import PreferencesFile

    monkeypatch.delenv("SOCRA_TTS_LENGTH_SCALE", raising=False)
    prefs = PreferencesFile(tmp_path / "prefs.json")
    prefs.update({"socra_speaking_speed": "relaxed"})

    voice = FakePiperVoice()
    tts = PiperTTS(voice_loader=lambda _spec: voice, glossary_path=glossary_file, preferences=prefs)
    tts.load()

    # The page picks slow; its own write to the file has not landed (or failed).
    assert tts.set_speaking_speed("slow") is True
    prefs.update({"socra_theme": "dark"})
    tts.synthesize("after an unrelated write")

    assert voice.calls[-1][1] == 1.3


def test_save_speaking_speed_stores_it_in_the_preferences_file(glossary_file, tmp_path, monkeypatch):
    from socra_server.adapters.preferences_file import PreferencesFile

    monkeypatch.delenv("SOCRA_TTS_LENGTH_SCALE", raising=False)
    prefs = PreferencesFile(tmp_path / "prefs.json")
    prefs.update({"socra_theme": "dark"})

    voice = FakePiperVoice()
    tts = PiperTTS(voice_loader=lambda _spec: voice, glossary_path=glossary_file, preferences=prefs)
    tts.load()

    assert tts.save_speaking_speed("turbo") is False
    assert tts.save_speaking_speed("slow") is True
    assert tts.speaking_speed == "slow"
    assert prefs.read() == {"socra_speaking_speed": "slow", "socra_theme": "dark"}
    tts.synthesize("hello")
    assert voice.calls[-1][1] == 1.3


def test_save_speaking_speed_keeps_the_speed_when_the_file_cannot_be_written(glossary_file, tmp_path, monkeypatch):
    from socra_server.adapters.preferences_file import PreferencesFile

    monkeypatch.delenv("SOCRA_TTS_LENGTH_SCALE", raising=False)
    prefs = PreferencesFile(tmp_path / "prefs.json")
    voice = FakePiperVoice()
    tts = PiperTTS(voice_loader=lambda _spec: voice, glossary_path=glossary_file, preferences=prefs)
    tts.load()

    def locked(_changes):
        raise OSError("locked")

    monkeypatch.setattr(prefs, "update", locked)
    assert tts.save_speaking_speed("relaxed") is True
    tts.synthesize("hello")
    assert voice.calls[-1][1] == 1.15


def test_unreadable_preferences_file_does_not_break_synthesis(glossary_file, tmp_path, monkeypatch):
    from socra_server.adapters.preferences_file import PreferencesFile

    monkeypatch.delenv("SOCRA_TTS_LENGTH_SCALE", raising=False)
    prefs = PreferencesFile(tmp_path / "prefs.json")
    prefs.update({"socra_speaking_speed": "slow"})

    voice = FakePiperVoice()
    tts = PiperTTS(voice_loader=lambda spec: voice, glossary_path=glossary_file, preferences=prefs)
    tts.load()

    def boom():
        raise OSError("locked")

    monkeypatch.setattr(prefs, "read", boom)
    # Trigger a disk change so _sync attempts a read; synthesis must still succeed.
    (tmp_path / "prefs.json").write_text('{"socra_speaking_speed":"relaxed"}', encoding="utf-8")
    tts.synthesize("still works")
    assert voice.calls[0][1] == 1.3


def test_set_speaking_speed_does_not_block_while_voice_loads(glossary_file, tmp_path, monkeypatch):
    """Regression: the WS handler's speed change must not wait for the model download/load."""
    import threading

    from socra_server.adapters.preferences_file import PreferencesFile

    started = threading.Event()
    release = threading.Event()
    voice = FakePiperVoice()

    def slow_loader(_spec):
        started.set()
        assert release.wait(timeout=5)
        return voice

    prefs = PreferencesFile(tmp_path / "prefs.json")
    stored: list[dict] = []
    # Persistence is tested on its own; no disk I/O may sit inside the timed window.
    monkeypatch.setattr(prefs, "update", lambda changes: stored.append(dict(changes)) or dict(changes))
    tts = PiperTTS(voice_loader=slow_loader, glossary_path=glossary_file, preferences=prefs)
    loader_thread = threading.Thread(target=tts.load)
    loader_thread.start()
    try:
        assert started.wait(timeout=2)
        done = threading.Event()

        def update_speed():
            assert tts.set_speaking_speed("relaxed") is True
            assert tts.save_speaking_speed("slow") is True
            assert tts.speaking_speed == "slow"
            done.set()

        caller = threading.Thread(target=update_speed)
        caller.start()
        # The timeout is only a hang guard: a blocked caller waits for the loader's 5 s release.
        assert done.wait(timeout=2), "save_speaking_speed waited for the voice loader"
        caller.join(timeout=1)
        assert stored == [{"socra_speaking_speed": "slow"}]
    finally:
        release.set()
        loader_thread.join(timeout=2)


def test_cross_process_aba_preference_update_is_not_dropped(glossary_file, tmp_path, monkeypatch):
    """Regression: switching relaxed -> slow (WS, stored by this server) -> relaxed (other process) must not stay stuck at slow."""
    from socra_server.adapters.preferences_file import PreferencesFile

    monkeypatch.delenv("SOCRA_TTS_LENGTH_SCALE", raising=False)
    prefs = PreferencesFile(tmp_path / "prefs.json")
    prefs.update({"socra_speaking_speed": "relaxed"})

    voice = FakePiperVoice()
    tts = PiperTTS(voice_loader=lambda _spec: voice, glossary_path=glossary_file, preferences=prefs)
    tts.load()
    assert tts.speaking_speed == "relaxed"

    # Process A page switches to slow via WS (the server stores it), then its own PUT lands.
    assert tts.set_speaking_speed("slow") is True
    assert tts.save_speaking_speed("slow") is True
    prefs.update({"socra_speaking_speed": "slow"})
    # Process B switches back to relaxed on disk before Process A synthesizes.
    PreferencesFile(tmp_path / "prefs.json").update({"socra_speaking_speed": "relaxed"})

    tts.synthesize("after cross-process switch")
    assert voice.calls[-1][1] == 1.15


def test_non_utf8_preferences_file_does_not_crash_startup_or_synthesis(glossary_file, tmp_path, monkeypatch):
    """Regression: corrupt non-UTF-8 preferences.json must fall back to normal, not crash startup."""
    from socra_server.adapters.preferences_file import PreferencesFile

    monkeypatch.delenv("SOCRA_TTS_LENGTH_SCALE", raising=False)
    path = tmp_path / "prefs.json"
    path.write_bytes(b"\xff\xfe{\x00")
    prefs = PreferencesFile(path)

    voice = FakePiperVoice()
    tts = PiperTTS(voice_loader=lambda _spec: voice, glossary_path=glossary_file, preferences=prefs)
    tts.load()
    tts.synthesize("hello")
    assert voice.calls[0][1] == 1.0


def test_deleted_preferences_file_resets_to_normal(glossary_file, tmp_path, monkeypatch):
    from socra_server.adapters.preferences_file import PreferencesFile

    monkeypatch.delenv("SOCRA_TTS_LENGTH_SCALE", raising=False)
    prefs = PreferencesFile(tmp_path / "prefs.json")
    prefs.update({"socra_speaking_speed": "slow"})

    voice = FakePiperVoice()
    tts = PiperTTS(voice_loader=lambda _spec: voice, glossary_path=glossary_file, preferences=prefs)
    tts.load()
    tts.synthesize("one")

    prefs.path.unlink()
    tts.synthesize("two")
    assert [scale for _, scale in voice.calls] == [1.3, 1.0]


def test_build_apps_wires_preferences_file_to_piper_tts(tmp_path, monkeypatch):
    import asyncio
    from socra_server import __main__ as main_mod
    from socra_server.adapters.preferences_file import PreferencesFile

    prefs = PreferencesFile(tmp_path / "prefs.json")
    prefs.update({"socra_speaking_speed": "slow"})
    loop = asyncio.new_event_loop()
    try:
        _, _, loader = main_mod._build_apps(loop, preferences=prefs)
        assert loader.tts.speaking_speed == "slow"
    finally:
        loop.close()
